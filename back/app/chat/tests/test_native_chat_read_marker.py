"""Exercise the browser read cursor against the canonical PostgreSQL journal."""

import asyncio
from datetime import datetime, timezone
from uuid import UUID, uuid4

import httpx
import pytest
from sqlalchemy import delete, select, text, update
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from app.agent.models import Agent, Title
from app.connection import Connection
from app.messenger.models import Message, MessengerUser, Room, RoomUser
from app.services import ServiceModel
from core.authorize import Assignment, Privilege, Role
from core.database import middleware as database_middleware
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.user.models import User
from core.user.user_service import encrypt_password


@pytest.mark.asyncio
async def test_native_marker_persists_personal_journal_position(
    committed_database: async_sessionmaker[AsyncSession], monkeypatch: pytest.MonkeyPatch,
) -> None:
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    password = "A synthetic reader's password 481"
    stamp = datetime(2026, 8, 24, 9, 0, tzinfo=timezone.utc)
    async with committed_database.begin() as writer:
        codes = ["CHAT_ACCESS", "CHAT_IMPERSONATE"]
        privileges = {p.code: p for p in await writer.scalars(select(Privilege).where(Privilege.code.in_(codes)))}
        viewer = Role(code="synthetic-marker-viewer", privileges=[privileges["CHAT_ACCESS"]])
        delegate = Role(code="synthetic-marker-delegate", privileges=list(privileges.values()))
        owner = User(email="native-marker-owner@example.com", hashed_password=encrypt_password(password),
                     is_active=True, language="en")
        manager = User(email="native-marker-manager@example.com", hashed_password=encrypt_password(password),
                       is_active=True, language="en")
        title = Title(label="Synthetic marker title", gender="X")
        writer.add_all([owner, manager, title, viewer, delegate])
        await writer.flush()
        writer.add_all([Assignment(user_id=owner.id, role_id=viewer.id, is_default=True),
                        Assignment(user_id=manager.id, role_id=delegate.id, is_default=True)])
        agent = Agent(user_id=manager.id, title_id=title.id, code="synthetic-marker-agent",
                      first_name="Synthetic", last_name="Marker", agent_driver="internal")
        writer.add(agent)
        await writer.flush()
        chat = (await writer.scalars(select(ServiceModel).where(ServiceModel.code == "chat"))).one()
        bridge = ServiceModel(code="synthetic-marker-bridge", label="Synthetic marker bridge")
        writer.add(bridge)
        await writer.flush()
        connection = Connection(service_id=chat.id, agent_id=agent.id, active=True)
        bridge_connection = Connection(service_id=bridge.id, agent_id=agent.id, active=True)
        writer.add_all([connection, bridge_connection])
        await writer.flush()

        def room(name: str, connection_id: int) -> Room:
            return Room(connection_id=connection_id, external_id=name, label=name,
                        conversation_type="text", kind="direct")

        shared = room("synthetic-marker-room", connection.id)
        other = room("synthetic-marker-other", connection.id)
        empty = room("synthetic-marker-empty", connection.id)
        external = room("synthetic-marker-external", bridge_connection.id)
        human = MessengerUser(service_id=chat.id, external_id=f"user:{owner.id}", display_name="Synthetic reader")
        linked = MessengerUser(service_id=bridge.id, external_id="synthetic-external-user", display_name="Synthetic reader",
                               galaris_user_id=owner.id)
        persona = MessengerUser(service_id=chat.id, external_id=f"agent:{agent.id}", display_name="Synthetic sender",
                                is_ai=True, agent_id=agent.id)
        writer.add_all([shared, other, empty, external, human, linked, persona])
        await writer.flush()
        writer.add_all([RoomUser(room_id=shared.id, user_id=human.id, role="owner"),
                        RoomUser(room_id=shared.id, user_id=persona.id),
                        RoomUser(room_id=other.id, user_id=persona.id),
                        RoomUser(room_id=empty.id, user_id=human.id, role="owner"),
                        RoomUser(room_id=external.id, user_id=linked.id)])

        def message(name: str, target: Room, *, removed: bool = False, pending: bool = False) -> Message:
            return Message(connection_id=connection.id, service_id=chat.id, platform="internal",
                           remote_message_id=name, room_id=target.external_id, messenger_room_id=target.id,
                           sender_messenger_user_id=persona.id, messenger_user_id=persona.id, user_id=persona.external_id,
                           text=f"Synthetic journal {name}", direction="outbound", created_at=stamp,
                           counts_as_unread=not pending, deleted_at=stamp if removed else None,
                           metadata_={"conversation_output_pending": pending})

        old = message("old", shared)
        newest_visible = message("new", shared)
        unpublished = message("pending", shared, pending=True)
        foreign = message("foreign", other)
        removed = message("historized", shared, removed=True)
        bridge_message = Message(
            connection_id=bridge_connection.id, service_id=bridge.id, platform="matrix", direction="inbound",
            remote_message_id="synthetic-provider-cursor", room_id=external.external_id,
            messenger_room_id=external.id, text="Synthetic external journal entry", created_at=stamp,
        )
        writer.add_all([old, newest_visible, unpublished, foreign, removed, bridge_message])
        await writer.flush()

        def position(item: Message) -> tuple[UUID, int]:
            assert item.journal_position is not None
            return item.id, item.journal_position

        room_id, empty_id, external_id = shared.id, empty.id, external.id
        member_id, persona_id, external_member_id = human.id, persona.id, linked.id
        old_position, new_position, pending_position = position(old), position(newest_visible), position(unpublished)
        rejected = [item.id for item in (foreign, removed)] + [uuid4()]
        agent_id, owner_email, manager_email, viewer_role = agent.id, owner.email, manager.email, viewer.id

    async def cursor(room_id: UUID, member_id: UUID) -> tuple[UUID | None, int | None] | None:
        async with committed_database() as reader:
            row = (await reader.execute(
                select(RoomUser.last_read_message_id, RoomUser.read_through_position)
                .where(RoomUser.room_id == room_id, RoomUser.user_id == member_id),
            )).one_or_none()
            return (row.last_read_message_id, row.read_through_position) if row is not None else None

    async def reset() -> None:
        async with committed_database.begin() as writer:
            await writer.execute(update(RoomUser).where(RoomUser.room_id == room_id, RoomUser.user_id == member_id)
                                 .values(last_read_message_id=None, read_through_position=None))

    async with (
        _standalone(settings.POSTGRES_DB) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
    ):
        async def login(address: str) -> dict[str, str]:
            native.cookies.clear()
            login = await native.post("/api/auth/login-json", json={"email": address, "password": password})
            assert login.status_code == 200, login.text
            return {"Authorization": f"Bearer {login.json()['access_token']}"}

        mine, managed = [await login(address) for address in (owner_email, manager_email)]
        base = f"/api/chat/rooms/{room_id}"
        url = f"{base}/read"

        displayed = await native.get(f"{base}/messages", headers=mine)
        assert displayed.status_code == 200, displayed.text
        assert {item["id"] for item in displayed.json()["items"]} == {str(old_position[0]), str(new_position[0])}
        before = await native.get(base, headers=mine)
        assert before.status_code == 200 and before.json()["unread_count"] == 2, before.text

        old_payload = {"message_id": str(old_position[0])}
        newest_payload = {"message_id": str(new_position[0])}
        oracle = await legacy.post(url, headers=mine, json=old_payload)
        assert oracle.status_code == 200 and oracle.json() == {"ok": True}, oracle.text
        assert await cursor(room_id, member_id) == old_position
        await reset()
        actual = await native.post(url, headers=mine, json=old_payload)
        assert actual.status_code == oracle.status_code, (actual.text, oracle.text)
        assert actual.json() == oracle.json()
        assert await cursor(room_id, member_id) == old_position

        new, duplicate = await asyncio.gather(native.post(url, headers=mine, json=newest_payload),
                                              native.post(url, headers=mine, json=old_payload))
        assert [response.json() for response in (new, duplicate) if response.status_code == 200] == [{"ok": True}] * 2
        assert await cursor(room_id, member_id) == new_position
        after = await native.get(base, headers=mine)
        assert after.status_code == 200 and after.json()["unread_count"] == 0, after.text

        async def same(path: str, headers: dict[str, str], status: int, payload: dict[str, object] | None = None) -> None:
            kwargs = {"json": payload} if payload is not None else {}
            oracle = await legacy.post(path, headers=headers, **kwargs)
            assert oracle.status_code == status, oracle.text
            actual = await native.post(path, headers=headers, **kwargs)
            assert actual.status_code == status, (actual.text, oracle.text)
            assert actual.json() == oracle.json(), (actual.text, oracle.text)

        for invalid in rejected:
            await same(url, mine, 404, {"message_id": str(invalid)})
        await same(url, mine, 422)
        await same(url, mine, 422, {"message_id": 9})
        await same(url, managed, 403, newest_payload)
        await same(f"{url}?agent_id={agent_id}", mine, 403, newest_payload)
        await same(f"{url}?agent_id={agent_id}", managed, 404, newest_payload)
        assert await cursor(room_id, persona_id) == (None, None)
        assert await cursor(room_id, member_id) == new_position

        # null/omitted message still means the latest stored position, not a
        # message projected by GET. The unchanged HTTP body publishes no ID.
        native_latest = await native.post(url, headers=mine, json={"message_id": None})
        assert native_latest.status_code == 200 and native_latest.json() == {"ok": True}, native_latest.text
        assert await cursor(room_id, member_id) == pending_position
        await reset()
        oracle_latest = await legacy.post(url, headers=mine, json={"message_id": None})
        assert oracle_latest.status_code == 200 and oracle_latest.json() == native_latest.json(), oracle_latest.text
        assert await cursor(room_id, member_id) == pending_position
        await same(f"/api/chat/rooms/{empty_id}/read", mine, 200, {})
        assert await cursor(empty_id, member_id) == (None, None)

        unsupported = await native.post(f"/api/chat/rooms/{external_id}/read", headers=mine, json={})
        assert unsupported.status_code == 501, unsupported.text
        assert await cursor(external_id, external_member_id) == (None, None)

        # Begin a user removal, then prove the candidate has passed its
        # initial assertions and is blocked on the exact membership it writes.
        await reset()
        async with committed_database.begin() as writer:
            scope = RoomUser.room_id == room_id, RoomUser.user_id == member_id
            await writer.execute(select(RoomUser).where(*scope).with_for_update())
            blocker_pid = await writer.scalar(text("SELECT pg_backend_pid()"))
            inflight = asyncio.create_task(native.post(url, headers=mine, json=newest_payload))
            try:
                async with committed_database() as monitor, asyncio.timeout(2):
                    while not await monitor.scalar(text(
                        "SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE datname=current_database() "
                        "AND wait_event_type='Lock' AND :blocker=ANY(pg_blocking_pids(pid)))",
                    ), {"blocker": blocker_pid}):
                        if inflight.done():
                            early = inflight.result()
                            pytest.fail(f"The marker did not wait for the membership: {early.status_code} {early.text}")
                        # PostgreSQL freezes a statistics sample within a transaction.
                        await monitor.rollback()
                        await asyncio.sleep(0.01)
                await writer.execute(delete(RoomUser).where(*scope))
            except BaseException:
                inflight.cancel()
                await asyncio.gather(inflight, return_exceptions=True)
                raise
        late = await inflight
        assert late.status_code == 404 and late.json() == {"detail": "Resource not found."}, late.text
        assert await cursor(room_id, member_id) is None
        await same(url, mine, 403, newest_payload)

        async with committed_database.begin() as writer:
            writer.add(RoomUser(room_id=shared.id, user_id=member_id, role="owner"))
            await writer.execute(delete(Assignment).where(Assignment.role_id == viewer_role))
        await same(url, mine, 403, newest_payload)
        assert await cursor(room_id, member_id) == (None, None)
