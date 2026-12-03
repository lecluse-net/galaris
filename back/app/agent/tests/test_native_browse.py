"""Compare Agent catalogue, detail and picker reads with the existing Python API."""

from base64 import b64decode
from datetime import datetime, timezone

import httpx
import pytest
from sqlalchemy import delete, select
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from app.agent.models import Agent, AgentTeam, Title
from app.llm.profile_models import LlmProfile
from core.authorize import Assignment, Privilege, Role
from core.database import middleware as database_middleware
from core.http.tests.test_native_http import _standalone
from core.params import Param, Params, runtime_settings
from core.settings import settings
from core.team import TeamModel, TeamUserModel
from core.user.models import User
from core.user.user_service import encrypt_password


_LIST = "/api/agents"
_SELECTION = f"{_LIST}/selection"
_PASSWORD = "synthetic-agent-catalogue-723"


@pytest.mark.asyncio
async def test_native_agent_editor_catalogues_match_for_the_selected_role(
    committed_database: async_sessionmaker[AsyncSession], monkeypatch: pytest.MonkeyPatch,
) -> None:
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    monkeypatch.setattr(runtime_settings, "DEFAULT_LANGUAGE", "en")
    local_email = "synthetic-editor-local@example.com"
    denied_email = "synthetic-editor-reader@example.com"
    other_email = "synthetic-editor-other@example.com"
    inactive_email = "synthetic-editor-inactive@example.com"
    password = encrypt_password(_PASSWORD)
    async with committed_database.begin() as writer:
        codes = ("AGENT_ACCESS", "AGENT_EDIT", "AGENT_MANAGE_ALL")
        grants = {privilege.code: privilege for privilege in await writer.scalars(
            select(Privilege).where(Privilege.code.in_(codes)),
        )}
        local = Role(code="synthetic-editor-local", privileges=[grants["AGENT_EDIT"]])
        global_role = Role(code="synthetic-editor-global", privileges=[grants["AGENT_EDIT"], grants["AGENT_MANAGE_ALL"]])
        read_role = Role(code="synthetic-editor-read", privileges=[grants["AGENT_ACCESS"]])
        editor = User(email=local_email, display_name="Synthetic local editor", hashed_password=password, language="fr", is_active=True)
        reader = User(email=denied_email, hashed_password=password, language="fr", is_active=True)
        other = User(email=other_email, hashed_password=password, is_active=True)
        inactive = User(email=inactive_email, hashed_password=password, is_active=False)
        title = Title(label="Synthetic selectable title", gender="F")
        early = TeamModel(name="Synthetic A group", order=-40, description="Do not include this field")
        late = TeamModel(name="Synthetic Z group", order=-40)
        archived = TeamModel(name="Synthetic archived group", order=-50, deleted_at=datetime(2026, 1, 23, tzinfo=timezone.utc))
        writer.add_all([local, global_role, read_role, editor, reader, other, inactive, title, early, late, archived])
        await writer.flush()
        editor_id, global_id, title_id, early_id, late_id, archived_id = (
            editor.id, global_role.id, title.id, early.id, late.id, archived.id,
        )
        global_assignment = Assignment(user_id=editor.id, role_id=global_id)
        writer.add_all([Assignment(user_id=editor.id, role_id=local.id, is_default=True),
                        Assignment(user_id=reader.id, role_id=read_role.id, is_default=True), global_assignment])
        await writer.flush()
        global_assignment_id = global_assignment.id

    async with (
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
        _standalone(settings.POSTGRES_DB) as native,
    ):
        async def login(email: str) -> dict[str, str]:
            native.cookies.clear()
            result = await native.post("/api/auth/login-json", json={"email": email, "password": _PASSWORD})
            assert result.status_code == 200
            native.cookies.clear()
            return {"Authorization": f"Bearer {result.json()['access_token']}"}

        headers = await login(local_email)
        reader_headers = await login(denied_email)

        async def compared(path: str, bearer: dict[str, str], status: int = 200):
            reference = await legacy.get(f"{_LIST}/{path}", headers=bearer)
            assert reference.status_code == status
            actual = await native.get(f"{_LIST}/{path}", headers=bearer)
            assert actual.status_code == status, (path, actual.text)
            assert actual.json() == reference.json()
            return actual.json()

        detail = {"id": title_id, "label": "Synthetic selectable title", "gender": "F", "agent_id": None}
        assert await compared(f"titles/{title_id}", headers) == detail
        assert detail in await compared("titles?limit=500", reader_headers)
        assert len(await compared("titles?limit=1", reader_headers)) == 1
        assert await compared("titles/0", headers, 404) == {"detail": "Fonction introuvable"}
        assert [row["id"] for row in await compared("groups?limit=2", reader_headers)] == [early_id, late_id]
        assert [row["id"] for row in await compared("groups?skip=1&limit=1", reader_headers)] == [late_id]
        assert await compared(f"groups/{early_id}", headers) == {
            "id": early_id, "name": "Synthetic A group", "order": -40, "agent_id": None,
        }
        assert await compared(f"groups/{archived_id}", headers, 404) == {"detail": "Groupe introuvable"}
        await compared("titles?skip=-1&limit=501", headers, 422)
        await compared("groups/invalid-group-id", headers, 422)
        await compared("groups?limit=501", {}, 401)
        await compared("managers", reader_headers, 403)
        own = {"id": editor_id, "email": local_email, "display_name": "Synthetic local editor",
               "agent_id": None, "is_current_user": True}
        assert await compared("managers", headers) == [own]

        switch = await legacy.post("/api/authorize/switch-role", json={"role_id": global_id}, headers=headers)
        assert switch.status_code == 200
        global_headers = {"Authorization": f"Bearer {switch.json()['access_token']}"}
        candidates = await compared("managers", global_headers)
        assert own in candidates
        assert {candidate["email"] for candidate in candidates} >= {local_email, other_email, denied_email}
        assert inactive_email not in {candidate["email"] for candidate in candidates}
        assert all(candidate.keys() == own.keys() for candidate in candidates)
        async with committed_database.begin() as writer:
            await writer.execute(delete(Assignment).where(Assignment.id == global_assignment_id))
        await compared("managers", global_headers, 403)
        assert await compared("managers", await login(local_email)) == [own]


@pytest.mark.asyncio
async def test_native_agent_catalogue_matches_deployed_scope_projection_and_pagination(
    committed_database: async_sessionmaker[AsyncSession], monkeypatch: pytest.MonkeyPatch,
) -> None:
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    monkeypatch.setattr(runtime_settings, "DEFAULT_LANGUAGE", "en")
    email = "synthetic-catalogue-owner@example.com"
    other_email = "synthetic-catalogue-other@example.com"
    hashed_password = encrypt_password(_PASSWORD)
    retired_at = datetime(2026, 1, 23, 8, 41, 5, tzinfo=timezone.utc)
    async with committed_database.begin() as writer:
        codes = ("AGENT_ACCESS", "AGENT_EDIT", "AGENT_MANAGE_ALL")
        privileges = {privilege.code: privilege for privilege in await writer.scalars(
            select(Privilege).where(Privilege.code.in_(codes)),
        )}
        assert set(privileges) == set(codes)
        owner = User(email=email, hashed_password=hashed_password, display_name="Synthetic local manager", is_active=True,
                     language="fr")
        other = User(email=other_email, hashed_password=hashed_password, is_active=True, language="fr")
        local = Role(code="synthetic-catalogue-read", privileges=[privileges["AGENT_ACCESS"]])
        global_role = Role(code="synthetic-catalogue-global", privileges=[privileges["AGENT_EDIT"], privileges["AGENT_MANAGE_ALL"]])
        denied_role = Role(code="synthetic-management-without-read", privileges=[privileges["AGENT_MANAGE_ALL"]])
        title = Title(label="Synthetic civilité", gender="F")
        live_team = TeamModel(name="Synthetic live catalogue team")
        archived_team = TeamModel(name="Synthetic archived catalogue team", deleted_at=retired_at)
        writer.add_all([owner, other, local, global_role, denied_role, title, live_team, archived_team])
        await writer.flush()
        global_assignment = Assignment(user_id=owner.id, role_id=global_role.id)
        writer.add_all([Assignment(user_id=owner.id, role_id=local.id, is_default=True), global_assignment,
                        Assignment(user_id=other.id, role_id=denied_role.id, is_default=True)])
        model = await writer.scalar(select(LlmProfile).limit(1))
        assert model is not None
        own = Agent(user_id=owner.id, title_id=title.id, code="catalogue-owned", first_name="Zoé", last_name="One",
                    job_description="<p>Synthetic editor</p>", voice="tts:007", updated_at=retired_at,
                    profile_id=model.id)
        peer = Agent(user_id=other.id, title_id=title.id, code="catalogue-peer", first_name="Émile", last_name="Team",
                     job_title="Synthetic team profile", profile_id=model.id, avatar=b"synthetic-avatar-presence",
                     voice="realtime:007:synthetic%20voice")
        outside = Agent(user_id=other.id, title_id=title.id, code="catalogue-private", first_name="alice", last_name="Outside",
                        job_title="Synthetic unrelated profile", agent_driver="claude_embedded")
        retired = Agent(user_id=owner.id, title_id=title.id, code="catalogue-retired", first_name="Alan", last_name="Retired",
                        deleted_at=retired_at)
        archived_peer = Agent(user_id=other.id, title_id=title.id, code="catalogue-archived-team-peer", first_name="Betty",
                              last_name="Archive")
        writer.add_all([own, peer, outside, retired, archived_peer, *(
            Agent(user_id=owner.id, title_id=title.id, code=f"catalogue-extra-{index}", first_name=f"Zz{index:02}", last_name="Extra")
            for index in range(50)
        )])
        await writer.flush()
        writer.add_all([TeamUserModel(team_id=live_team.id, user_id=owner.id),
                        TeamUserModel(team_id=archived_team.id, user_id=owner.id),
                        AgentTeam(team_id=live_team.id, agent_id=peer.id),
                        AgentTeam(team_id=live_team.id, agent_id=retired.id),
                        AgentTeam(team_id=archived_team.id, agent_id=peer.id),
                        AgentTeam(team_id=archived_team.id, agent_id=archived_peer.id)])
        await writer.flush()
        await writer.merge(Param(name=Params.DEFAULT_LANGUAGE, value="en"))
        owner_id, own_id, peer_id, outside_id, retired_id, archived_id = owner.id, own.id, peer.id, outside.id, retired.id, archived_peer.id
        team_id, global_role_id, global_assignment_id = live_team.id, global_role.id, global_assignment.id

    async with (
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
        _standalone(settings.POSTGRES_DB) as native,
    ):
        # A caller cannot use invalid query parameters to turn an auth denial into a field probe.
        missing = await native.get(f"{_LIST}?limit=501")
        expected = await legacy.get(f"{_LIST}?limit=501")
        assert missing.status_code == expected.status_code == 401 and missing.json() == expected.json()
        assert missing.headers["WWW-Authenticate"] == "Bearer"
        invalid_path = f"{_LIST}/invalid-catalogue-id"
        denied_detail = await native.get(invalid_path)
        assert denied_detail.status_code == 401 and denied_detail.json() == missing.json()
        assert denied_detail.headers["WWW-Authenticate"] == "Bearer"
        login = await native.post("/api/auth/login-json", json={"email": email, "password": _PASSWORD})
        assert login.status_code == 200
        headers = {"Authorization": f"Bearer {login.json()['access_token']}"}

        async def compared(query: str, bearer: dict[str, str] = headers) -> list[dict]:
            reference = await legacy.get(f"{_LIST}{query}", headers=bearer)
            actual = await native.get(f"{_LIST}{query}", headers=bearer)
            assert actual.status_code == reference.status_code == 200
            assert actual.json() == reference.json()
            return actual.json()

        async def compared_detail(agent_id: int | str, status: int = 200, bearer: dict[str, str] = headers) -> dict:
            path = f"{_LIST}/{agent_id}"
            reference = await legacy.get(path, headers=bearer)
            actual = await native.get(path, headers=bearer)
            assert actual.status_code == reference.status_code == status
            assert actual.json() == reference.json()
            return actual.json()

        first_page = await compared("")
        assert len(first_page) == 50
        all_visible = await compared("?skip=0&limit=500")
        assert len(all_visible) == 52
        assert all_visible[:50] == first_page and all_visible[50:] == await compared("?skip=50&limit=500")
        assert [row["id"] for row in all_visible[:2]] == [peer_id, own_id]
        assert await compared("?skip=1&limit=integer&limit=1.0") == all_visible[1:2]
        assert await compared("?skip=500&limit=500") == []
        assert {outside_id, retired_id, archived_id}.isdisjoint(row["id"] for row in all_visible)
        visible_peer, managed = all_visible[:2]
        assert visible_peer["team_ids"] == [team_id] and visible_peer["avatar_uri"] == f"galaris://agent/{peer_id}/avatar"
        assert not {"user", "user_id", "agent_driver", "task_harness_id", "memory_item_id", "profile_id", "profile", "voice"} & visible_peer.keys()
        assert managed["user"]["id"] == owner_id and managed["is_owner"] is True and managed["voice"] == "tts:7"
        assert managed["updated_at"] == "2026-01-23T08:41:05Z"
        assert await compared_detail(managed["id"]) == managed
        assert await compared_detail(visible_peer["id"]) == visible_peer
        for unavailable in (outside_id, retired_id, archived_id, 0):
            assert await compared_detail(unavailable, 404) == {"detail": "Agent introuvable"}
        invalid_id = await compared_detail("invalid-catalogue-id", 422)
        assert invalid_id["detail"][0]["loc"] == ["path", "id"]
        assert "invalid-catalogue-id" not in str(invalid_id)
        assert (await native.put(f"{_LIST}/{own_id}", headers=headers, json={"job_title": "No mutation"})).status_code == 403
        assert await compared_detail(own_id) == managed
        selected = await compared("?agent_driver=internal&limit=500")
        assert len(selected) == 51 and all(row["is_owner"] for row in selected)

        invalid = await native.get(f"{_LIST}?skip=-1&limit=501", headers=headers)
        expected = await legacy.get(f"{_LIST}?skip=-1&limit=501", headers=headers)
        assert invalid.status_code == expected.status_code == 422 and invalid.json() == expected.json()

        switch = await legacy.post("/api/authorize/switch-role", json={"role_id": global_role_id}, headers=headers)
        assert switch.status_code == 200
        global_headers = {"Authorization": f"Bearer {switch.json()['access_token']}"}
        globally_visible = await compared("?limit=500", global_headers)
        assert outside_id in [row["id"] for row in globally_visible] and retired_id not in [row["id"] for row in globally_visible]
        assert next(row for row in globally_visible if row["id"] == peer_id)["voice"] == "realtime:7:synthetic%20voice"
        assert [row["id"] for row in await compared("?agent_driver=claude_embedded", global_headers)] == [outside_id]
        assert await compared_detail(outside_id, bearer=global_headers) == next(row for row in globally_visible if row["id"] == outside_id)
        assert await compared_detail(retired_id, 404, global_headers) == {"detail": "Agent introuvable"}

        async with committed_database.begin() as writer:
            await writer.execute(delete(Assignment).where(Assignment.id == global_assignment_id))
            await writer.execute(delete(TeamUserModel).where(TeamUserModel.team_id == team_id, TeamUserModel.user_id == owner_id))
        stale = await native.get(_LIST, headers=global_headers)
        expected = await legacy.get(_LIST, headers=global_headers)
        assert stale.status_code == expected.status_code == 403 and stale.json() == expected.json()
        assert stale.json()["detail"].startswith("Privilège manquant")
        assert await compared_detail(outside_id, 403, global_headers) == stale.json()
        assert await compared_detail(peer_id, 404) == {"detail": "Agent introuvable"}
        assert await compared("?limit=500") == selected

        async with committed_database.begin() as writer:
            account = await writer.get(User, owner_id)
            assert account is not None
            account.is_active = False
        assert await compared_detail(own_id, 401) == missing.json()

        no_read = await native.post("/api/auth/login-json", json={"email": other_email, "password": _PASSWORD})
        assert no_read.status_code == 200
        no_read_headers = {"Authorization": f"Bearer {no_read.json()['access_token']}"}
        assert (await native.get(_LIST, headers=no_read_headers)).status_code == 403
        assert (await compared_detail(outside_id, 403, no_read_headers))["detail"].startswith("Privilège manquant")


@pytest.mark.asyncio
async def test_native_agent_selection_matches_all_live_resource_picker_scopes(
    committed_database: async_sessionmaker[AsyncSession], monkeypatch: pytest.MonkeyPatch,
) -> None:
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    monkeypatch.setattr(runtime_settings, "DEFAULT_LANGUAGE", "en")
    portrait = b64decode(
        "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR4nGP8/x8AAwMCAHwG0LwAAAAASUVORK5CYII="
    )
    date = datetime(2026, 1, 23, 8, 41, 5, tzinfo=timezone.utc)
    first_mail = "synthetic-picker-owner@example.com"
    viewer_mail = "synthetic-picker-viewer@example.com"
    password = encrypt_password(_PASSWORD)
    async with committed_database.begin() as writer:
        privileges = {row.code: row for row in await writer.scalars(
            select(Privilege).where(Privilege.code.in_(("TEAM_ACCESS", "AGENT_MANAGE_ALL"))),
        )}
        owner = User(email=first_mail, hashed_password=password, language="en", is_active=True)
        viewer = User(email=viewer_mail, hashed_password=password, language="en", is_active=True)
        peer_owner = User(email="synthetic-picker-peer@example.com", hashed_password=password, is_active=True)
        team_reader = Role(code="synthetic-picker-teams", privileges=[privileges["TEAM_ACCESS"]])
        global_manager = Role(code="synthetic-picker-manager", privileges=[privileges["AGENT_MANAGE_ALL"]])
        signed_in = Role(code="synthetic-picker-signed", privileges=[])
        late = TeamModel(name="Synthetic shared team", order=20)
        early = TeamModel(name="Synthetic ordered team", order=10)
        tied = TeamModel(name="Synthetic ordered tie", order=10)
        foreign = TeamModel(name="Synthetic outside team", order=30)
        archived = TeamModel(name="Synthetic archived team", order=0, deleted_at=date)
        title = Title(label="Synthetic picker title", gender="F")
        writer.add_all([owner, viewer, peer_owner, team_reader, global_manager, signed_in, early, tied, late,
                        foreign, archived, title])
        await writer.flush()
        global_assignment = Assignment(user_id=owner.id, role_id=global_manager.id)
        team_assignment = Assignment(user_id=owner.id, role_id=team_reader.id, is_default=True)
        writer.add_all([
            team_assignment,
            Assignment(user_id=viewer.id, role_id=signed_in.id, is_default=True), global_assignment,
        ])
        own = Agent(user_id=owner.id, title_id=title.id, code="picker-own", first_name="Zoé", last_name="Example",
                    updated_at=date, avatar=portrait, personality="<p>Synthetic private field</p>")
        peer = Agent(user_id=peer_owner.id, title_id=title.id, code="picker-peer", first_name="Émile", last_name="Example",
                     updated_at=date.replace(microsecond=123400), agent_driver="claude_embedded")
        outside = Agent(user_id=peer_owner.id, title_id=title.id, code="picker-outside", first_name="alice",
                        last_name="Example", avatar=portrait)
        retired = Agent(user_id=owner.id, title_id=title.id, code="picker-retired", first_name="Aaron",
                        last_name="Example", deleted_at=date)
        archived_peer = Agent(user_id=peer_owner.id, title_id=title.id, code="picker-archived-peer",
                              first_name="Bob", last_name="Example")
        writer.add_all([own, peer, outside, retired, archived_peer])
        await writer.flush()
        writer.add_all([
            TeamUserModel(team_id=late.id, user_id=owner.id), TeamUserModel(team_id=late.id, user_id=viewer.id),
            TeamUserModel(team_id=archived.id, user_id=viewer.id),
            AgentTeam(team_id=late.id, agent_id=peer.id), AgentTeam(team_id=early.id, agent_id=peer.id),
            AgentTeam(team_id=tied.id, agent_id=peer.id), AgentTeam(team_id=archived.id, agent_id=peer.id),
            AgentTeam(team_id=foreign.id, agent_id=outside.id), AgentTeam(team_id=late.id, agent_id=retired.id),
            AgentTeam(team_id=archived.id, agent_id=archived_peer.id),
        ])
        owner_id, viewer_id, own_id, peer_id, outside_id = owner.id, viewer.id, own.id, peer.id, outside.id
        retired_id, archived_id, shared_id = retired.id, archived_peer.id, late.id
        global_role, assignment_id, team_assignment_id = global_manager.id, global_assignment.id, team_assignment.id
        team_cards = [{"id": t.id, "name": t.name, "order": t.order}
                      for t in sorted([early, tied, late], key=lambda team: (team.order, team.id))]

    async with (
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
        _standalone(settings.POSTGRES_DB) as native,
    ):
        async def compared(query="", *, headers=None, status=200):
            reference = await legacy.get(f"{_SELECTION}{query}", headers=headers)
            actual = await native.get(f"{_SELECTION}{query}", headers=headers)
            assert actual.status_code == reference.status_code == status, (actual.text, reference.text)
            assert actual.json() == reference.json()
            return actual.json()

        async def login(email):
            native.cookies.clear()  # A separate browser session for each actor.
            response = await native.post("/api/auth/login-json", json={"email": email, "password": _PASSWORD})
            assert response.status_code == 200
            return {"Authorization": f"Bearer {response.json()['access_token']}"}

        headers = await login(first_mail)
        outsider = await login(viewer_mail)
        catalogue = await compared(headers=headers)
        native.cookies.clear()
        await compared(status=401)
        assert [row["id"] for row in catalogue] == [peer_id, own_id]
        assert catalogue[0]["label"] == "Émile Example" and catalogue[0]["teams"] == team_cards
        assert catalogue[0]["updated_at"] == "2026-01-23T08:41:05.123400Z"
        assert catalogue[1]["updated_at"] == "2026-01-23T08:41:05Z" and catalogue[1]["has_avatar"] is True
        assert all(row["driver"] is None for row in catalogue)
        assert {"id", "agent_id", "label", "has_avatar", "updated_at", "driver", "teams"} == catalogue[0].keys()
        assert all(row["id"] == row["agent_id"] for row in catalogue)
        owned = await compared("?scope=invalid&scope=management", headers=headers)
        assert [row["id"] for row in owned] == [own_id] and owned[0]["driver"] == "internal"
        dialogue = await compared("?scope=dialogue", headers=headers)
        assert [row["id"] for row in dialogue] == [peer_id, own_id]
        assert all(row["updated_at"] is None and row["driver"] is None for row in dialogue)
        all_teams = await compared("?scope=teams", headers=headers)
        tracked = (outside_id, archived_id, peer_id, own_id)
        assert [row["id"] for row in all_teams if row["id"] in tracked] == list(tracked)
        assert retired_id not in {row["id"] for row in all_teams}
        assert next(row for row in all_teams if row["id"] == archived_id)["teams"] == []
        assert all(row["updated_at"] is None and row["driver"] is None for row in all_teams)

        assert [row["id"] for row in await compared(headers=outsider)] == [peer_id]
        assert await compared("?scope=management", headers=outsider) == []
        assert await compared("?scope=teams", headers=outsider, status=403) == {"detail": "Team access required"}
        invalid = await compared("?scope=invalid", headers=outsider, status=422)
        assert invalid["detail"][0]["loc"] == ["query", "scope"]
        redacted = await compared("?scope=cat", headers=outsider, status=422)
        assert "<redacted>alogue" in redacted["detail"][0]["msg"]
        assert (await native.post(_SELECTION, headers=headers)).status_code == 405
        assert (await native.get(_LIST, headers=headers)).status_code == 403
        assert (await native.get(f"{_LIST}/{outside_id}/avatar", headers=headers)).content == portrait
        assert (await native.get(f"{_LIST}/{outside_id}/avatar", headers=outsider)).status_code == 404

        switched = await legacy.post("/api/authorize/switch-role", headers=headers, json={"role_id": global_role})
        assert switched.status_code == 200
        manager = {"Authorization": f"Bearer {switched.json()['access_token']}"}
        visible = await compared("?scope=management", headers=manager)
        assert next(row for row in visible if row["id"] == peer_id)["driver"] == "claude_embedded"
        assert outside_id in {row["id"] for row in visible}
        await compared("?scope=teams", headers=manager, status=403)
        async with committed_database.begin() as writer:
            await writer.execute(delete(Assignment).where(Assignment.id.in_([assignment_id, team_assignment_id])))
            await writer.execute(delete(TeamUserModel).where(
                TeamUserModel.team_id == shared_id, TeamUserModel.user_id.in_([owner_id, viewer_id]),
            ))
        assert await compared("?scope=management", headers=manager) == owned
        await compared("?scope=teams", headers=headers, status=403)
        assert [row["id"] for row in await compared("?scope=dialogue", headers=headers)] == [own_id]
        assert await compared(headers=outsider) == []
        async with committed_database.begin() as writer:
            account = await writer.get(User, viewer_id)
            assert account is not None
            account.is_active = False
        await compared("?scope=management", headers=outsider, status=401)
