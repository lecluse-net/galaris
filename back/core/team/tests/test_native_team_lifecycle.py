"""Verify team catalogue ordering and revocation against the historical routers."""

import asyncio
from contextlib import AsyncExitStack
from datetime import datetime, timezone
from uuid import UUID, uuid4

import httpx
import pytest
from sqlalchemy import delete, select, text, update
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from app.agent import Agent, AgentTeamModel
from app.agent.models import Title
from app.document.effective_sharing import project_document_access
from app.document.models import Document
from app.share import ShareEffectiveAccess, ShareGrant
from core.authorize import Assignment, Privilege, Role
from core.database import middleware as database_middleware
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.socket.tests.socket_wire import Client
from core.socket.tests.test_socket_document import INVALIDATE, document_client
from core.socket.tests.test_socket_standalone import MEMORY, expect_listener, mounted_socket
from core.team.models import Team, TeamAudit, TeamUser
from core.user import UserModel
from core.user.user_service import encrypt_password


_PASSWORD = "Synthetic team catalogue lifecycle 57"


async def account(db: AsyncSession, code: str, *grants: str) -> UserModel:
    human = UserModel(email=f"team-lifecycle-{code}@example.com", is_active=True,
                      hashed_password=encrypt_password(_PASSWORD))
    permissions = list(await db.scalars(select(Privilege).where(Privilege.code.in_(grants))))
    role = Role(code=f"team-lifecycle-{code}", privileges=permissions)
    db.add_all([human, role])
    await db.flush()
    db.add(Assignment(user_id=human.id, role_id=role.id, is_default=True))
    return human


async def login(client: httpx.AsyncClient, human: UserModel, *, personal: bool = False) -> dict[str, str]:
    client.cookies.clear()
    signed = await client.post("/api/auth/login-json", json={"email": human.email, "password": _PASSWORD})
    assert signed.status_code == 200, signed.text
    headers = {"Authorization": f"Bearer {signed.json()['access_token']}"}
    if personal:
        token = await client.post("/api/auth/me/tokens", json={"label": "Synthetic team lifecycle"}, headers=headers)
        assert token.status_code == 201, token.text
        headers = {"Authorization": f"Bearer {token.json()['token']}"}
    client.cookies.clear()
    return headers


@pytest.mark.asyncio
async def test_native_team_move_matches_live_order_and_single_audit(
    committed_database: async_sessionmaker[AsyncSession], monkeypatch: pytest.MonkeyPatch,
) -> None:
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    async with committed_database.begin() as writer:
        editor = await account(writer, "position", "TEAM_ACCESS", "TEAM_EDIT")
        partial = await account(writer, "less", "TEAM_EDIT")
        zulu, alpha, beta, gone = (
            Team(name="Synthetic Zulu", order=1),
            Team(name="Synthetic Alpha", order=1),
            Team(name="Synthetic Beta", order=7),
            Team(name="Synthetic Former", order=0, deleted_at=datetime.now(timezone.utc)),
        )
        writer.add_all([zulu, alpha, beta, gone])
        await writer.flush()

    async def evidence() -> tuple[list[tuple[int, int]], list[object]]:
        async with committed_database() as db:
            order = (await db.execute(select(Team.id, Team.order)
                     .where(Team.id.in_([zulu.id, alpha.id, beta.id])).order_by(Team.order, Team.name, Team.id))).all()
            audits = list(await db.scalars(select(TeamAudit.details).where(
                TeamAudit.created_by == editor.id, TeamAudit.action == "team.reorder").order_by(TeamAudit.id)))
            return [(entry.id, entry.order) for entry in order], audits

    async with (
        _standalone(settings.POSTGRES_DB) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
    ):
        allowed = await login(native, editor, personal=True)
        denied = await login(native, partial)
        path = f"/api/teams/{beta.id}/position"
        checks = (
            (denied, {"target_team_id": alpha.id}, 403),
            (allowed, {"target_team_id": gone.id}, 404),
            (allowed, {"target_team_id": 0, "after": "invalid"}, 422),
            (allowed, {"target_team_id": beta.id}, 204),
            (allowed, {"target_team_id": alpha.id}, 204),
            (allowed, {"target_team_id": alpha.id}, 204),
            (allowed, {"target_team_id": zulu.id, "after": True}, 204),
        )

        async def replay(client: httpx.AsyncClient) -> tuple[list[bytes], tuple[list[tuple[int, int]], list[object]]]:
            bodies: list[bytes] = []
            for headers, body, expected in checks:
                response = await client.put(path, headers=headers, json=body)
                assert response.status_code == expected, response.text
                bodies.append(response.content)
            return bodies, await evidence()

        historical = await replay(legacy)
        async with committed_database.begin() as writer:
            for team, order in ((zulu, 1), (alpha, 1), (beta, 7)):
                await writer.execute(update(Team).where(Team.id == team.id)
                                     .values(order=order, updated_at=None, updated_by=None))
            await writer.execute(delete(TeamAudit).where(TeamAudit.created_by == editor.id))
        modern = await replay(native)
        assert [httpx.Response(200, content=body).json() if body else None for body in modern[0]] == [
            httpx.Response(200, content=body).json() if body else None for body in historical[0]
        ]
        assert modern[1] == historical[1]
        assert modern[1] == (
            [(alpha.id, 0), (zulu.id, 1), (beta.id, 2)],
            [{"before": [alpha.id, zulu.id, beta.id], "after": [beta.id, alpha.id, zulu.id]},
             {"before": [beta.id, alpha.id, zulu.id], "after": [alpha.id, zulu.id, beta.id]}],
        )


@pytest.mark.asyncio
async def test_native_team_archive_matches_soft_delete_retracts_access_and_rolls_back(
    committed_database: async_sessionmaker[AsyncSession], monkeypatch: pytest.MonkeyPatch,
) -> None:
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    original_update_time = datetime(2026, 1, 15, tzinfo=timezone.utc)
    async with committed_database.begin() as writer:
        # Delete historically requires both Team grants, but no browser session.
        editor = await account(writer, "archive", "TEAM_EDIT", "TEAM_ACCESS")
        partial = await account(writer, "archive-partial", "TEAM_EDIT")
        viewer = await account(writer, "events", "TEAM_ACCESS", "DOCUMENT_ACCESS", "MEMORY_ACCESS")
        second = await account(writer, "second", "DOCUMENT_ACCESS")
        title = Title(label="Synthetic archive agent", gender="M")
        writer.add(title)
        await writer.flush()
        agent = Agent(title_id=title.id, user_id=editor.id, code="synthetic-team-archive-agent",
                      first_name="Synthetic", last_name="Archive")
        writer.add(agent)
        await writer.flush()
        fixtures: list[tuple[Team, Document, Document]] = []
        for variant in ("legacy", "native"):
            team = Team(name=f"Synthetic archive {variant}", manager_user_id=viewer.id, order=4,
                        updated_at=original_update_time, updated_by=viewer.id)
            direct = Document(id=uuid4(), title="Synthetic direct grant", owner_user_id=editor.id,
                              provider_code="native", resource_id="", content="<p>Direct</p>", content_hash="0" * 64)
            inherited = Document(id=uuid4(), title="Synthetic group grant", owner_user_id=viewer.id,
                                 provider_code="native", resource_id="", content="<p>Group</p>", content_hash="0" * 64)
            inherited.group_access = 2
            writer.add_all([team, direct, inherited])
            await writer.flush()
            writer.add_all([
                TeamUser(team_id=team.id, user_id=viewer.id), TeamUser(team_id=team.id, user_id=second.id),
                AgentTeamModel(team_id=team.id, agent_id=agent.id),
                ShareGrant(share_id=direct.share_id, team_id=team.id, can_write=True),
                ShareGrant(share_id=direct.share_id, user_id=second.id, can_write=False),
            ])
            fixtures.append((team, direct, inherited))
        await project_document_access(writer, [doc.share_id for _, direct, inherited in fixtures
                                                for doc in (direct, inherited)])

    async def grant_ids(share_id: UUID) -> set[tuple[int | None, int | None, bool]]:
        async with committed_database() as db:
            rows = (await db.execute(select(ShareEffectiveAccess.user_id, ShareEffectiveAccess.agent_id,
                    ShareEffectiveAccess.can_write).where(ShareEffectiveAccess.share_id == share_id))).all()
            return {(row.user_id, row.agent_id, row.can_write) for row in rows}

    async def catalogue(team: Team) -> tuple[bool, int | None, bool, int | None, set[int], set[int], list[object]]:
        async with committed_database() as db:
            stored = (await db.scalars(select(Team).where(Team.id == team.id)
                                         .execution_options(include_historized=True))).one()
            humans = set(await db.scalars(select(TeamUser.user_id).where(TeamUser.team_id == team.id)))
            agents = set(await db.scalars(select(AgentTeamModel.agent_id).where(AgentTeamModel.team_id == team.id)))
            audits = list(await db.scalars(select(TeamAudit.details).where(
                TeamAudit.action == "team.delete", TeamAudit.details["before"]["id"].as_integer() == team.id)))
            for audit in audits:
                assert audit == {"before": {"id": team.id, "name": team.name, "description": "", "order": 4,
                                          "manager_user_id": viewer.id, "human_count": 0,
                                          "human_members": [], "manager": None}}
            return (stored.deleted_at is not None, stored.deleted_by, stored.updated_at == original_update_time,
                    stored.updated_by, humans, agents, [audit["before"]["order"] for audit in audits])

    before_direct = {(editor.id, None, True), (viewer.id, None, True), (second.id, None, True), (None, agent.id, True)}
    before_group = {(viewer.id, None, True), (second.id, None, True), (None, agent.id, True)}
    after_direct = {(editor.id, None, True), (second.id, None, False)}
    after_group = {(viewer.id, None, True), (second.id, None, True), (None, agent.id, True)}
    # The common viewer still owns a legacy group policy through the other
    # live fixture, so deleting just one team must retain that independent route.
    async with (
        mounted_socket() as (_, endpoint),
        httpx.AsyncClient(base_url=endpoint, timeout=8, trust_env=False) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
        AsyncExitStack() as peers,
    ):
        allowed = await login(native, editor, personal=True)
        editor_browser = await login(native, editor)
        viewer_browser = await login(native, viewer)
        partial_pat = await login(native, partial, personal=True)
        old, direct_old, group_old = fixtures[0]
        new, direct_new, group_new = fixtures[1]
        old_path, new_path = f"/api/teams/{old.id}", f"/api/teams/{new.id}"
        assert await grant_ids(direct_new.share_id) == before_direct
        assert await grant_ids(group_new.share_id) == before_group
        assert (await legacy.delete(old_path, headers=partial_pat)).status_code == 403
        first = await legacy.delete(old_path, headers=allowed)
        assert first.status_code == 204, first.text
        assert (await legacy.delete(old_path, headers=allowed)).status_code == 404
        assert await grant_ids(direct_old.share_id) == after_direct
        assert await grant_ids(group_old.share_id) == after_group
        await expect_listener(endpoint, "socket_document_listener")
        await expect_listener(endpoint, "socket_memory_listener")
        informed, denied = document_client(), document_client()

        def watch_memory(client: Client) -> None:
            client.socket.on(MEMORY, lambda payload: client.events.put_nowait((MEMORY, payload)))

        for peer, auth in ((informed, viewer_browser), (denied, editor_browser)):
            watch_memory(peer)
            await peers.enter_async_context(peer.connect(
                endpoint, {"token": auth["Authorization"].split()[1], "events": [INVALIDATE, MEMORY]}, ["websocket"],
            ))
        for headers in (viewer_browser, partial_pat):
            refusal = await native.delete(new_path, headers=headers)
            assert refusal.status_code == 403
            assert refusal.json() == (await legacy.delete(new_path, headers=headers)).json()
        async with committed_database.begin() as writer:
            await writer.execute(text("""CREATE FUNCTION public.synthetic_archive_projection_failure()
                RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN
                RAISE EXCEPTION 'Synthetic team projection failure'; END; $$"""))
            await writer.execute(text(f"""CREATE TRIGGER synthetic_archive_projection_failure
                BEFORE DELETE ON public.share_effective_access FOR EACH ROW
                WHEN (OLD.share_id='{direct_new.share_id}'::uuid)
                EXECUTE FUNCTION public.synthetic_archive_projection_failure()"""))
        try:
            failed = await native.delete(new_path, headers=allowed)
            assert failed.status_code == 500, failed.text
            assert await catalogue(new) == (False, None, True, viewer.id, {viewer.id, second.id}, {agent.id}, [])
            assert await grant_ids(direct_new.share_id) == before_direct
            assert await grant_ids(group_new.share_id) == before_group
            await informed.expect_no_event()
        finally:
            async with committed_database.begin() as writer:
                await writer.execute(text("DROP TRIGGER synthetic_archive_projection_failure ON public.share_effective_access"))
                await writer.execute(text("DROP FUNCTION public.synthetic_archive_projection_failure()"))

        # Queue both real HTTP requests behind the existing sharing lock so
        # the race is reproducible and both transactions reached PostgreSQL.
        async with asyncio.TaskGroup() as requests:
            async with committed_database.begin() as writer:
                await writer.execute(text("SELECT pg_advisory_xact_lock(1195656264, 0)"))
                pair = [requests.create_task(native.delete(new_path, headers=allowed)) for _ in range(2)]
                async with asyncio.timeout(5):
                    while await writer.scalar(text("""SELECT count(*) FROM pg_locks
                        WHERE locktype='advisory' AND classid=1195656264 AND objid=0 AND NOT granted
                        AND database=(SELECT oid FROM pg_database WHERE datname=current_database())""")) != 2:
                        await asyncio.sleep(.02)
        assert sorted(request.result().status_code for request in pair) == [204, 404]
        notice = [await asyncio.wait_for(informed.events.get(), 3) for _ in range(2)]
        assert {event for event, _ in notice} == {INVALIDATE, MEMORY}
        assert all(payload == {"data": {}} for _, payload in notice)
        await informed.expect_no_event()
        await denied.expect_no_event()
        assert await catalogue(new) == await catalogue(old) == (
            True, editor.id, True, viewer.id, {viewer.id, second.id}, {agent.id}, [4],
        )
        assert await grant_ids(direct_new.share_id) == after_direct
        assert await grant_ids(group_new.share_id) == {(viewer.id, None, True)}
        assert await grant_ids(group_old.share_id) == {(viewer.id, None, True)}
        async with committed_database() as writer:
            assert set(await writer.scalars(select(ShareGrant.team_id).where(
                ShareGrant.share_id.in_([direct_new.share_id, direct_old.share_id]),
                ShareGrant.team_id.is_not(None)))) == {old.id, new.id}
