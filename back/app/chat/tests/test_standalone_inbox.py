"""Compare the private inbox projection with the Python HTTP contract."""

from datetime import datetime, timedelta, timezone
from uuid import uuid4

import httpx
import pytest
from sqlalchemy import delete, select, update

from app.agent.models import Agent, Title
from app.connection import Connection
from app.messenger.models import Interaction, Message, MessengerUser, Room, RoomUser
from app.services import ServiceModel
from core.authorize import Assignment, Privilege, Role
from core.authorize.models import RolePrivilege
from core.database import middleware as database_middleware
from core.http.tests.test_native_http import _standalone
from core.params import runtime_settings
from core.params.models import Param
from core.settings import settings
from core.user.models import User
from core.user.user_service import encrypt_password


INBOX = "/api/chat/inbox"
PASSWORD = "Synthetic inbox reading workshop 64"


def summary(unread, questions=0, expiry=None):
    return {
        "unread_count": unread,
        "pending_question_count": questions,
        "pending_question_next_expiry": expiry.isoformat().replace("+00:00", "Z") if expiry else None,
    }


@pytest.mark.asyncio
async def test_native_inbox_reprojects_live_personal_membership_and_selected_role(committed_database, monkeypatch):
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    channels = '["internal","nextcloud_talk"]'
    monkeypatch.setattr(runtime_settings, "MESSENGER_ENABLED_CHANNELS", channels)
    now = datetime.now(timezone.utc).replace(microsecond=0)
    approval_expiry = now + timedelta(hours=1, microseconds=123456)
    external_expiry = now + timedelta(hours=2)
    async with committed_database.begin() as writer:
        await writer.merge(Param(name="MESSENGER_ENABLED_CHANNELS", value=channels))
        codes = ("CHAT_ACCESS", "CHAT_IMPERSONATE", "PERMISSION_DECIDE")
        grants = {p.code: p for p in await writer.scalars(select(Privilege).where(Privilege.code.in_(codes)))}
        reader = Role(code="synthetic-inbox-reader", privileges=[grants["CHAT_ACCESS"]])
        approver = Role(code="synthetic-inbox-approver", privileges=[
            grants["CHAT_ACCESS"], grants["PERMISSION_DECIDE"],
        ])
        delegated = Role(code="synthetic-inbox-manager", privileges=[
            grants["CHAT_ACCESS"], grants["CHAT_IMPERSONATE"],
        ])
        unprivileged = Role(code="synthetic-inbox-denied")
        owner, manager, blocked = [
            User(email=f"synthetic-inbox-{name}@example.com", is_active=True, language="en",
                 hashed_password=encrypt_password(PASSWORD))
            for name in ("owner", "manager", "denied")
        ]
        title = Title(label="Synthetic inbox title", gender="X")
        writer.add_all([owner, manager, blocked, reader, approver, delegated, unprivileged, title])
        await writer.flush()
        writer.add_all([
            Assignment(user_id=owner.id, role_id=reader.id, is_default=True),
            Assignment(user_id=owner.id, role_id=approver.id),
            Assignment(user_id=manager.id, role_id=delegated.id, is_default=True),
            Assignment(user_id=blocked.id, role_id=unprivileged.id, is_default=True),
        ])
        agent = Agent(user_id=manager.id, title_id=title.id, code="synthetic-inbox-agent",
                      first_name="Synthetic", last_name="Inbox", agent_driver="internal")
        chat = (await writer.scalars(select(ServiceModel).where(ServiceModel.code == "chat"))).one()
        bridge = ServiceModel(code="synthetic-inbox-bridge", label="Synthetic bridge",
                              messenger_config={"service": "nextcloud_talk"})
        writer.add_all([agent, bridge])
        await writer.flush()

        def identity(service, external, user=None, ai=False):
            return MessengerUser(service_id=service.id, external_id=external, display_name=external,
                                 galaris_user_id=user, agent_id=agent.id if ai else None, is_ai=ai)

        human = identity(chat, f"user:{owner.id}", owner.id)
        other = identity(chat, f"user:{manager.id}", manager.id)
        agent_identity = identity(chat, f"agent:{agent.id}", ai=True)
        linked = identity(bridge, "synthetic-bridge-owner", owner.id)
        connection = Connection(agent_id=agent.id, service_id=chat.id, active=True)
        external = Connection(agent_id=agent.id, service_id=bridge.id, active=True)
        writer.add_all([human, other, agent_identity, linked, connection, external])
        await writer.flush()

        def room(name, conn, kind="text"):
            return Room(connection_id=conn.id, external_id=name, label=name,
                        conversation_type=kind, kind="direct")

        main_room, archive, foreign, voice, shared, bridge_archive = (
            room("inbox-main", connection), room("inbox-archive", connection),
            room("inbox-foreign", connection), room("inbox-audio", connection, "audio"),
            room("inbox-nextcloud", external), room("inbox-nextcloud-archive", external),
        )
        writer.add_all([main_room, archive, foreign, voice, shared, bridge_archive])
        await writer.flush()
        member = RoomUser(room_id=main_room.id, user_id=human.id, role="owner", muted=True)
        writer.add_all([
            member, RoomUser(room_id=main_room.id, user_id=agent_identity.id),
            RoomUser(room_id=archive.id, user_id=human.id, archived=True),
            RoomUser(room_id=foreign.id, user_id=other.id), RoomUser(room_id=voice.id, user_id=human.id),
            RoomUser(room_id=shared.id, user_id=linked.id),
            RoomUser(room_id=bridge_archive.id, user_id=linked.id, archived=True),
        ])

        def message(name, room, conn, *, platform="internal", by=None, unread=True):
            return Message(connection_id=conn.id, service_id=conn.service_id, platform=platform, direction="outbound",
                           remote_message_id=name, messenger_room_id=room.id, room_id=room.external_id,
                           text="Synthetic inbox message", sender_messenger_user_id=by,
                           counts_as_unread=unread, status="accepted")

        read = message("previously-read", main_room, connection)
        writer.add(read)
        await writer.flush()
        member.read_through_position = read.journal_position
        ordinary = message("new", main_room, connection)
        ask = message("requires-approval", main_room, connection, unread=False)
        prompt = message("ordinary-question", main_room, connection, unread=False)
        nextcloud = message("external-question", shared, external, platform="nextcloud_talk")
        nextcloud_old = message("archived-question", bridge_archive, external, platform="nextcloud_talk")
        writer.add_all([
            ordinary, ask, prompt, nextcloud, nextcloud_old,
            message("self", main_room, connection, by=human.id),
            message("passive", main_room, connection, unread=False),
            message("archived", archive, connection),
            message("foreign", foreign, connection),
            message("audio", voice, connection),
        ])
        await writer.flush()

        def question(msg, room, conn, *, for_user, kind="process_human_activity", expiry=None, status="PENDING"):
            return Interaction(reference=uuid4().hex[:12], kind=kind, title="Synthetic inbox question",
                               agent_id=agent.id, connection_id=conn.id, service_id=conn.service_id,
                               room_id=room.external_id, user_id=for_user, prompt_message_id=str(msg.id),
                               expires_at=expiry, status=status)

        writer.add_all([
            question(ask, main_room, connection, for_user=human.external_id,
                     kind="remembered_permission", expiry=approval_expiry),
            question(prompt, main_room, connection, for_user=None),
            question(prompt, main_room, connection, for_user=other.external_id, expiry=approval_expiry),
            question(prompt, main_room, connection, for_user=None, expiry=now - timedelta(seconds=1)),
            question(prompt, main_room, connection, for_user=None, status="RESOLVED"),
            question(nextcloud, shared, external, for_user=linked.external_id, expiry=external_expiry),
            question(nextcloud_old, bridge_archive, external, for_user=linked.external_id, expiry=approval_expiry),
        ])
        emails = owner.email, manager.email, blocked.email
        selected_role, decide = approver.id, grants["PERMISSION_DECIDE"].id
        room_id, member_id, agent_id = main_room.id, human.id, agent.id
        owner_id = owner.id
        conn_id, service_id, locator = connection.id, chat.id, main_room.external_id

    async with (
        _standalone(settings.POSTGRES_DB) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
    ):
        async def login(email):
            native.cookies.clear()
            opened = await native.post("/api/auth/login-json", json={"email": email, "password": PASSWORD})
            assert opened.status_code == 200, opened.text
            return {"Authorization": f"Bearer {opened.json()['access_token']}"}

        async def observe(headers, expected, *, python=None):
            old = await legacy.get(INBOX, headers=headers)
            assert old.status_code == 200 and old.json() == (expected if python is None else python), old.text
            new = await native.get(INBOX, headers={**headers, "If-None-Match": '"synthetic-stale"'})
            assert new.status_code == 200 and new.json() == expected, new.text
            assert "no-store" in new.headers["cache-control"]

        owner, manager, blocked = [await login(email) for email in emails]
        await observe(owner, summary(1, 2, external_expiry))
        delegated_room = await native.get(f"/api/chat/rooms/{room_id}", headers=manager,
                                          params={"agent_id": agent_id})
        assert delegated_room.status_code == 200, delegated_room.text
        await observe(manager, summary(1))
        assert (await native.get(INBOX)).status_code == 401
        assert (await legacy.get(INBOX, headers=blocked)).status_code == 403
        assert (await native.get(INBOX, headers=blocked)).status_code == 403
        assert (await native.post(INBOX, headers=owner)).status_code == 405

        another_family = await login(emails[0])
        chosen = await native.post("/api/authorize/switch-role", headers=another_family,
                                   json={"role_id": selected_role})
        assert chosen.status_code == 200, chosen.text
        approving = {"Authorization": f"Bearer {chosen.json()['access_token']}"}
        await observe(approving, summary(1, 3, approval_expiry))
        await observe(owner, summary(1, 2, external_expiry))
        async with committed_database.begin() as writer:
            await writer.execute(delete(RolePrivilege).where(RolePrivilege.role_id == selected_role,
                                                             RolePrivilege.privilege_id == decide))
        await observe(approving, summary(1, 2, external_expiry))

        async with committed_database.begin() as writer:
            await writer.merge(Param(name="MESSENGER_ENABLED_CHANNELS", value='["internal"]'))
        monkeypatch.setattr(runtime_settings, "MESSENGER_ENABLED_CHANNELS", '["internal"]')
        await observe(owner, summary(1, 1))

        async with committed_database.begin() as writer:
            def unavailable(name, *, removed=None, metadata=None):
                return Message(connection_id=conn_id, service_id=service_id, platform="internal", direction="outbound",
                               remote_message_id=name, messenger_room_id=room_id, room_id=locator, text="Synthetic hidden",
                               counts_as_unread=True, status="accepted", deleted_at=removed, metadata_=metadata or {})

            pending = unavailable("awaiting-link", metadata={"conversation_output_pending": True})
            writer.add_all([pending, unavailable("soft-deleted", removed=now)])
            await writer.flush()
            pending_id = pending.id
        # Legacy's ORM hides soft-deleted rows but still counts a staged
        # output. The native badge waits for the same publication as Timeline.
        await observe(owner, summary(1, 1), python=summary(2, 1))
        async with committed_database.begin() as writer:
            await writer.execute(update(Message).where(Message.id == pending_id).values(metadata_={}))
        await observe(owner, summary(2, 1))
        # A legacy, not-yet-linked internal identity still owns its addressed
        # question. The unread aggregate requires the recorded linked user.
        async with committed_database.begin() as writer:
            await writer.execute(update(MessengerUser).where(MessengerUser.id == member_id).values(galaris_user_id=None))
        await observe(owner, summary(0, 1))
        async with committed_database.begin() as writer:
            await writer.execute(update(MessengerUser).where(MessengerUser.id == member_id).values(galaris_user_id=owner_id))
        clicked = await native.post(f"/api/chat/rooms/{room_id}/read", headers=owner,
                                    json={"message_id": str(pending_id)})
        assert clicked.status_code == 200, clicked.text
        after = await native.get(INBOX, headers=owner)
        assert after.status_code == 200 and after.json() == summary(0, 1), after.text

    async with committed_database.begin() as writer:
        await writer.execute(delete(RoomUser).where(RoomUser.room_id == room_id, RoomUser.user_id == member_id))
    # A fresh HTTP service using the same browser identity cannot recover a
    # cached summary or a pending question belonging to a former membership.
    async with _standalone(settings.POSTGRES_DB) as reopened:
        response = await reopened.get(INBOX, headers=owner)
        assert response.status_code == 200 and response.json() == summary(0), response.text
