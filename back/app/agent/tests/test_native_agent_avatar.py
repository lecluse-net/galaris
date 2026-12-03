"""Agent and Chat portraits keep their distinct live display scopes."""

from base64 import b64decode
from datetime import datetime, timezone

import httpx
import pytest
from sqlalchemy import delete, select
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from app.agent.models import Agent, AgentTeam, Title
from core.authorize import Assignment, Privilege, Role
from core.database import middleware as database_middleware
from core.http.tests.test_native_http import _standalone
from core.params import Param, Params, runtime_settings
from core.settings import settings
from core.team import TeamModel, TeamUserModel
from core.user.models import User
from core.user.user_service import encrypt_password


_PNG = b64decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR4nGP8/x8AAwMCAHwG0LwAAAAASUVORK5CYII=")
_GIF = b64decode("R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7")
_WEBP = b"RIFF\x20\x00\x00\x00WEBPVP8L synthetic catalogue portrait"
_JPEG = b"\xff\xd8synthetic catalogue portrait\xff\xd9"


@pytest.mark.asyncio
async def test_native_agent_portrait_keeps_live_selected_scope_and_private_cache_contract(
    committed_database: async_sessionmaker[AsyncSession], monkeypatch: pytest.MonkeyPatch,
) -> None:
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    monkeypatch.setattr(runtime_settings, "DEFAULT_LANGUAGE", "en")
    password = "synthetic-agent-portrait-619"
    credentials = {"email": "synthetic-portrait-viewer@example.com", "password": password}
    retired_at = datetime(2026, 9, 15, 10, 0, 0, tzinfo=timezone.utc)
    async with committed_database.begin() as writer:
        codes = ("FILE_ACCESS", "TEAM_ACCESS", "AGENT_MANAGE_ALL", "CHAT_ACCESS")
        grants = {value.code: value for value in await writer.scalars(select(Privilege).where(Privilege.code.in_(codes)))}
        assert set(grants) == set(codes)
        local = Role(code="synthetic-portrait-local", privileges=[grants["FILE_ACCESS"], grants["CHAT_ACCESS"]])
        catalogue = Role(code="synthetic-portrait-catalogue", privileges=[grants["TEAM_ACCESS"], grants["CHAT_ACCESS"]])
        global_role = Role(code="synthetic-portrait-agent-global", privileges=[grants["AGENT_MANAGE_ALL"], grants["CHAT_ACCESS"]])
        files_only = Role(code="synthetic-portrait-files-only", privileges=[grants["FILE_ACCESS"]])
        viewer = User(email=credentials["email"], hashed_password=encrypt_password(password), is_active=True, language="fr")
        other = User(email="synthetic-portrait-other@example.com", hashed_password="unused", is_active=True)
        title = Title(label="Synthetic portrait title", gender="F")
        team = TeamModel(name="Synthetic active portrait team")
        writer.add_all([local, catalogue, global_role, files_only, viewer, other, title, team])
        await writer.flush()
        selected = Assignment(user_id=viewer.id, role_id=catalogue.id)
        writer.add_all([selected, Assignment(user_id=viewer.id, role_id=local.id, is_default=True),
                        Assignment(user_id=viewer.id, role_id=global_role.id),
                        Assignment(user_id=viewer.id, role_id=files_only.id),
                        TeamUserModel(user_id=viewer.id, team_id=team.id)])
        own = Agent(user_id=viewer.id, title_id=title.id, code="portrait-own", first_name="Synthetic own", last_name="", avatar=_PNG)
        peer = Agent(user_id=other.id, title_id=title.id, code="portrait-peer", first_name="Synthetic peer", last_name="", avatar=_GIF)
        outside = Agent(user_id=other.id, title_id=title.id, code="portrait-outside", first_name="Synthetic outside", last_name="", avatar=_WEBP)
        empty = Agent(user_id=viewer.id, title_id=title.id, code="portrait-empty", first_name="Synthetic empty", last_name="")
        retired = Agent(user_id=other.id, title_id=title.id, code="portrait-retired", first_name="Synthetic retired", last_name="",
                        avatar=_JPEG, deleted_at=retired_at)
        writer.add_all([own, peer, outside, empty, retired])
        await writer.flush()
        writer.add_all([AgentTeam(agent_id=peer.id, team_id=team.id), AgentTeam(agent_id=retired.id, team_id=team.id)])
        await writer.merge(Param(name=Params.DEFAULT_LANGUAGE, value="en"))
        own_id, peer_id, outside_id, empty_id, retired_id = own.id, peer.id, outside.id, empty.id, retired.id
        team_id, user_id, selected_id, global_id, assignment_id = team.id, viewer.id, catalogue.id, global_role.id, selected.id
        files_only_id = files_only.id

    async with (
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
        _standalone(settings.POSTGRES_DB) as native,
    ):
        path = f"/api/agents/{own_id}/avatar"
        anonymous = await legacy.get(path)
        unauthorized = await native.get(path)
        assert unauthorized.status_code == anonymous.status_code == 401 and unauthorized.json() == anonymous.json()
        assert unauthorized.headers["WWW-Authenticate"] == "Bearer"
        login = await native.post("/api/auth/login-json", json=credentials)
        assert login.status_code == 200
        local_headers = {"Authorization": f"Bearer {login.json()['access_token']}"}

        async def compared(
            id: int | str, bearer: dict[str, str], status: int,
            *, data: bytes = b"", media_type: str = "", detail: str = "", chat: bool = False,
        ) -> None:
            prefix = "/api/chat/agents" if chat else "/api/agents"
            url = f"{prefix}/{id}/avatar?updated_at=synthetic-client-revision"
            actual = await native.get(url, headers=bearer)
            reference = await legacy.get(url, headers=bearer)
            assert reference.status_code == status, reference.text
            assert actual.status_code == status, actual.text
            if status == 200:
                cache_policy = "private, max-age=86400" if chat else "private, no-cache"
                assert actual.content == reference.content == data
                assert actual.headers['Content-Type'] == reference.headers['Content-Type'] == media_type
                assert actual.headers['Cache-Control'] == reference.headers['Cache-Control'] == cache_policy
                assert "Set-Cookie" not in actual.headers
            else:
                assert actual.json() == reference.json()
                if detail:
                    assert actual.json() == {"detail": detail}

        async def selected_role(role_id: int) -> dict[str, str]:
            response = await legacy.post("/api/authorize/switch-role", headers=local_headers, json={"role_id": role_id})
            assert response.status_code == 200
            return {"Authorization": f"Bearer {response.json()['access_token']}"}

        assert (await native.get("/api/agents", headers=local_headers)).status_code == 403
        await compared(own_id, local_headers, 200, data=_PNG, media_type="image/png")
        await compared(peer_id, local_headers, 200, data=_GIF, media_type="image/gif")
        await compared(empty_id, local_headers, 404, detail="Avatar introuvable")
        for unavailable in (outside_id, retired_id, 0):
            await compared(unavailable, local_headers, 404, detail="Agent introuvable")
        invalid = await native.get("/api/agents/not-an-agent/avatar", headers=local_headers)
        assert invalid.status_code == 422 and invalid.json()["detail"][0]["loc"] == ["path", "id"]

        catalogue_headers = await selected_role(selected_id)
        await compared(outside_id, catalogue_headers, 200, data=_WEBP, media_type="image/webp")
        assert (await native.get("/api/agents", headers=catalogue_headers)).status_code == 403
        for unavailable in (retired_id, 0):
            await compared(unavailable, catalogue_headers, 404, detail="Avatar introuvable")

        global_headers = await selected_role(global_id)
        await compared(outside_id, global_headers, 200, data=_WEBP, media_type="image/webp")
        await compared(retired_id, global_headers, 404, detail="Agent introuvable")

        # A Chat list, message timeline or welcome card fetches its own
        # representation. TEAM_ACCESS by itself cannot reveal another team.
        await compared(own_id, {}, 401, chat=True)
        await compared(own_id, await selected_role(files_only_id), 403, chat=True)
        await compared(own_id, local_headers, 200, chat=True, data=_PNG, media_type="image/png")
        await compared(peer_id, local_headers, 200, chat=True, data=_GIF, media_type="image/gif")
        await compared(outside_id, catalogue_headers, 403, chat=True)
        await compared(outside_id, global_headers, 200, chat=True, data=_WEBP, media_type="image/webp")
        await compared(retired_id, global_headers, 403, chat=True)
        await compared("not-an-agent", global_headers, 403, chat=True)
        await compared(empty_id, local_headers, 404, chat=True, detail="Resource not found.")

        async with committed_database.begin() as writer:
            await writer.execute(delete(Assignment).where(Assignment.id == assignment_id))
            await writer.execute(delete(TeamUserModel).where(TeamUserModel.user_id == user_id, TeamUserModel.team_id == team_id))
            saved = await writer.get(Agent, own_id)
            assert saved is not None
            saved.avatar = _JPEG
        # A stale TEAM_ACCESS bearer cannot fall back to another assigned role.
        await compared(outside_id, catalogue_headers, 404, detail="Agent introuvable")
        await compared(peer_id, local_headers, 404, detail="Agent introuvable")
        await compared(own_id, local_headers, 200, data=_JPEG, media_type="image/jpeg")
        await compared(outside_id, catalogue_headers, 403, chat=True)
        await compared(peer_id, local_headers, 403, chat=True)
        await compared(own_id, local_headers, 200, chat=True, data=_JPEG, media_type="image/jpeg")
