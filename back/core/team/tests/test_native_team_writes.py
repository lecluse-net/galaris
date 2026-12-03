"""Exercise the browser's Team edit and membership cycle against real PostgreSQL."""

import asyncio
from contextlib import AsyncExitStack
from uuid import UUID, uuid4

import asyncpg
import httpx
import pytest
from sqlalchemy import select
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from app.document.models import Document
from app.share import ShareEffectiveAccess, ShareGrant
from core.authorize import Assignment, Privilege, Role
from core.settings import settings
from core.socket.tests.socket_wire import Client
from core.socket.tests.test_socket_document import INVALIDATE, document_client
from core.socket.tests.test_socket_standalone import MEMORY, expect_listener, mounted_socket
from core.team.models import Team, TeamAudit, TeamUser
from core.user import UserModel
from core.user.user_service import encrypt_password


@pytest.mark.asyncio
async def test_native_team_writes_commit_membership_access_and_anonymous_invalidations(
    committed_database: async_sessionmaker[AsyncSession],
) -> None:
    password = "Synthetic Team workspace password 17"
    password_hash = encrypt_password(password)
    identities = [
        UserModel(email=f"team-write-{code}@example.com", is_active=True, hashed_password=password_hash)
        for code in ("editor", "member-editor", "partial", "member")
    ]
    editor, membership_editor, partial_editor, member = identities
    invited = UserModel(email="team-write-invited@example.com", is_active=False, invitation_pending=True,
                        hashed_password=password_hash)
    disabled = UserModel(email="team-write-disabled@example.com", is_active=False, hashed_password=password_hash)
    codes = ("TEAM_ACCESS", "TEAM_EDIT", "TEAM_MEMBERS_EDIT", "DOCUMENT_ACCESS", "MEMORY_ACCESS")
    async with committed_database.begin() as writer:
        privileges = {p.code: p for p in await writer.scalars(select(Privilege).where(Privilege.code.in_(codes)))}
        writer.add_all([*identities, invited, disabled])
        await writer.flush()
        roles = [
            Role(code=f"native-team-write-{index}", privileges=[privileges[code] for code in role_codes])
            for index, role_codes in enumerate((("TEAM_ACCESS", "TEAM_EDIT"), ("TEAM_ACCESS", "TEAM_MEMBERS_EDIT"),
                                                ("TEAM_EDIT", "TEAM_MEMBERS_EDIT"), ("DOCUMENT_ACCESS", "MEMORY_ACCESS")))
        ]
        writer.add_all(roles)
        await writer.flush()
        editor_grant = Assignment(user_id=editor.id, role_id=roles[0].id, is_default=True)
        writer.add_all([editor_grant, *[
            Assignment(user_id=user.id, role_id=role.id, is_default=True)
            for user, role in zip(identities[1:], roles[1:], strict=True)
        ]])
        await writer.flush()
        editor_grant_id = editor_grant.id

    async with (
        mounted_socket() as (_, endpoint),
        httpx.AsyncClient(base_url=endpoint, timeout=5, trust_env=False) as native,
        AsyncExitStack() as peers,
    ):
        await expect_listener(endpoint, "socket_document_listener")
        await expect_listener(endpoint, "socket_memory_listener")

        async def login(account: UserModel) -> tuple[dict[str, str], httpx.Cookies]:
            native.cookies.clear()
            response = await native.post("/api/auth/login-json", json={"email": account.email, "password": password})
            assert response.status_code == 200, response.text
            return {"Authorization": f"Bearer {response.json()['access_token']}"}, httpx.Cookies(native.cookies)

        edit, _ = await login(editor)
        memberships, membership_cookies = await login(membership_editor)
        partial, _ = await login(partial_editor)
        reader, _ = await login(member)
        native.cookies.clear()
        def watch_memory(peer: Client) -> None:
            peer.socket.on(MEMORY, lambda payload: peer.events.put_nowait((MEMORY, payload)))

        viewer, denied = document_client(), document_client()
        for peer in (viewer, denied):
            watch_memory(peer)
        for peer, auth in ((viewer, reader), (denied, partial)):
            await peers.enter_async_context(peer.connect(
                endpoint, {"token": auth["Authorization"].split()[1], "events": [INVALIDATE, MEMORY]}, ["websocket"],
            ))
        base = "/api/teams"
        channels = {"galaris_document_update", "galaris_memory_invalidation"}
        queue: asyncio.Queue[tuple[str, str]] = asyncio.Queue()
        listener = await asyncpg.connect(
            host=settings.POSTGRES_HOST, port=settings.POSTGRES_PORT, user=settings.POSTGRES_USER,
            password=settings.POSTGRES_PASSWORD, database=settings.POSTGRES_DB,
        )

        def notified(_connection: asyncpg.Connection, _pid: int, channel: str, payload: str) -> None:
            queue.put_nowait((channel, payload))

        async def invalidations() -> None:
            events = await asyncio.wait_for(queue.get(), 3), await asyncio.wait_for(queue.get(), 3)
            assert set(events) == {(channel, "") for channel in channels}
            wakeups = [await asyncio.wait_for(viewer.events.get(), 3) for _ in channels]
            assert {event for event, _ in wakeups} == {INVALIDATE, MEMORY}
            assert all(payload == {"data": {}} for _, payload in wakeups)
            await denied.expect_no_event()

        async def no_invalidation() -> None:
            with pytest.raises(TimeoutError):
                await asyncio.wait_for(queue.get(), 0.1)

        async def shares(share_id: UUID) -> dict[int, bool]:
            async with committed_database() as db:
                grants = (await db.execute(select(ShareEffectiveAccess.user_id, ShareEffectiveAccess.can_write)
                          .where(ShareEffectiveAccess.share_id == share_id,
                                 ShareEffectiveAccess.user_id.is_not(None)))).all()
                return {user_id: can_write for user_id, can_write in grants if user_id is not None}

        try:
            for channel in channels:
                await listener.add_listener(channel, notified)
            create = {"name": "  Synthetic Native Team  ", "description": "First", "manager_user_id": editor.id}
            result = await native.post(base, json=create, headers=edit)
            assert result.status_code == 201, result.text
            team_id = result.json()["id"]
            assert result.json()["name"] == "Synthetic Native Team"
            assert result.json()["manager"]["id"] == editor.id and result.json()["human_count"] == 1
            assert [human["id"] for human in result.json()["human_members"]] == [editor.id]
            await invalidations()
            assert (await native.post(base, json=create, headers=partial)).status_code == 403
            assert (await native.post(base, json=create, headers=memberships)).status_code == 403
            invalid = await native.post(base, json={**create, "manager_user_id": disabled.id}, headers=edit)
            assert invalid.status_code == 422
            await no_invalidation()

            team = f"{base}/{team_id}"
            async with committed_database.begin() as writer:
                shared = Document(id=uuid4(), title="Synthetic team ACL", owner_user_id=editor.id, provider_code="native",
                                  resource_id="", content="<p>Synthetic</p>", content_hash="0" * 64, content_profile_version=1)
                legacy = Document(id=uuid4(), title="Synthetic old group policy", owner_user_id=member.id, provider_code="native",
                                  resource_id="", content="<p>Synthetic group</p>", content_hash="0" * 64, content_profile_version=1)
                legacy.group_access = 1
                writer.add_all([shared, legacy])
                await writer.flush()
                writer.add(ShareGrant(share_id=shared.share_id, team_id=team_id, can_write=True))
                shared_id, legacy_id = shared.share_id, legacy.share_id
                attachments = f"/api/documents/{shared.id}/attachments"
            member_path = f"{team}/humans/{member.id}"
            body = {"present": True}
            assert (await native.put(member_path, json=body, headers=edit)).status_code == 403
            assert (await native.put(member_path, json=body, headers=partial)).status_code == 403
            assert member.id not in await shares(shared_id)
            assert (await native.get(attachments, headers=reader)).status_code == 403
            assert (await native.put(member_path, json=body, headers=memberships)).status_code == 204
            await invalidations()
            assert (await shares(shared_id))[member.id] is True
            assert (await shares(legacy_id))[editor.id] is False
            assert (await native.get(attachments, headers=reader)).status_code == 200
            assert (await native.put(member_path, json=body, headers=memberships)).status_code == 204
            await invalidations()
            assert (await native.put(member_path, json={"present": False}, headers=memberships)).status_code == 204
            await invalidations()
            assert member.id not in await shares(shared_id) and editor.id not in await shares(legacy_id)
            assert (await native.get(attachments, headers=reader)).status_code == 403

            assert (await native.put(f"{team}/humans/{editor.id}", json={"present": False},
                                     headers=memberships)).status_code == 409
            assert (await native.put(f"{team}/manager", json={"user_id": member.id}, headers=edit)).status_code == 422
            assert (await native.put(f"{team}/humans/{invited.id}", json=body, headers=memberships)).status_code == 204
            await invalidations()
            assigned = await native.put(f"{team}/manager", json={"user_id": invited.id}, headers=edit)
            assert assigned.status_code == 204, assigned.text
            changed = await native.put(team, json={"name": "Renamed", "manager_user_id": editor.id}, headers=edit)
            assert changed.status_code == 200, changed.text
            assert changed.json()["description"] == "" and changed.json()["order"] == result.json()["order"]
            assert changed.json()["manager_user_id"] == editor.id
            await no_invalidation()  # manager and label-only changes do not alter membership

            issued = await native.post("/api/auth/me/tokens", json={"label": "Synthetic Team PAT"}, headers=edit)
            assert issued.status_code == 201, issued.text
            pat = {"Authorization": f"Bearer {issued.json()['token']}"}
            native.cookies.clear()
            assert (await native.post(base, json=create, headers=pat)).status_code == 403
            assert (await native.put(team, json={"name": "No manager change"}, headers=pat)).status_code == 200
            assert (await native.put(team, json={"name": "Forbidden", "manager_user_id": editor.id},
                                     headers=pat)).status_code == 403
            assert (await native.put(f"{team}/manager", json={"user_id": invited.id}, headers=pat)).status_code == 403
            cookie_name = settings.AUTH_REFRESH_COOKIE_NAME
            credential = membership_cookies.get(cookie_name)
            assert credential is not None
            assert (await native.post("/api/auth/logout", headers={
                **memberships, "Cookie": f"{cookie_name}={credential}",
            })).status_code == 200
            native.cookies.clear()
            assert (await native.put(member_path, json=body, headers=memberships)).status_code == 401
            async with committed_database.begin() as writer:
                grant = await writer.get(Assignment, editor_grant_id)
                assert grant is not None
                grant.soft_delete()
            assert (await native.put(team, json={"name": "Revoked"}, headers=edit)).status_code == 403
            await no_invalidation()

            async with committed_database() as writer:
                stored = (await writer.scalars(select(Team).where(Team.created_by == editor.id))).all()
                assert [(row.name, row.created_by, row.manager_user_id) for row in stored] == [
                    ("No manager change", editor.id, editor.id),
                ]
                members = set(await writer.scalars(select(TeamUser.user_id).where(TeamUser.team_id == team_id)))
                assert members == {editor.id, invited.id}
                audits = (await writer.scalars(select(TeamAudit)
                          .where(TeamAudit.created_by.in_([editor.id, membership_editor.id]))
                          .order_by(TeamAudit.id))).all()
                assert [(row.action, row.details["after"]) for row in audits if row.action == "team.human"] == [
                    ("team.human", True), ("team.human", True), ("team.human", True),
                    ("team.human", False), ("team.human", True),
                ]
                assert [row.created_by for row in audits if row.action == "team.manager"] == [editor.id]
        finally:
            await listener.close()
