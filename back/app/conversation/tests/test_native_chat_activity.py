"""Read the durable Chat timeline under the same authorization as its messages."""

from datetime import datetime, timedelta, timezone
from uuid import uuid4

import httpx
import pytest
from sqlalchemy import delete, select
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from app.agent.models import Agent, Title
from app.connection import Connection
from app.conversation.models import ConversationProcessLink, ConversationRound, ConversationRoundMessage
from app.messenger.models import Message, MessengerUser, Room, RoomUser
from app.process.models import ProcessDefinition, ProcessRun
from app.services import ServiceModel
from app.topic.models import Topic
from core.authorize import Assignment, Privilege, Role
from core.database import middleware as database_middleware
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.user.models import User
from core.user.user_service import encrypt_password


@pytest.mark.asyncio
async def test_native_activity_keeps_rounds_and_only_visible_message_pointers(
    committed_database: async_sessionmaker[AsyncSession], monkeypatch: pytest.MonkeyPatch,
) -> None:
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    password = "A quiet synthetic Chat test 250"
    stamp = datetime(2026, 8, 24, 9, 0, tzinfo=timezone.utc)
    trace_secret = "synthetic private trace must never appear in a room activity summary"
    async with committed_database.begin() as writer:
        privileges = {row.code: row for row in await writer.scalars(select(Privilege).where(Privilege.code.in_(
            ["CHAT_ACCESS", "CHAT_IMPERSONATE"],
        )))}
        read = Role(code="synthetic-chat-activity-read", privileges=[privileges["CHAT_ACCESS"]])
        delegate = Role(code="synthetic-chat-activity-delegate", privileges=list(privileges.values()))
        owner = User(email="native-activity-reader@example.com", hashed_password=encrypt_password(password),
                     is_active=True, language="en")
        manager = User(email="native-activity-manager@example.com", hashed_password=encrypt_password(password),
                       is_active=True, language="en")
        peer = User(email="native-activity-other@example.com", hashed_password=encrypt_password(password),
                    is_active=True, language="en")
        title = Title(label="Synthetic conversation activity", gender="X")
        topic = Topic(title="Synthetic room topic")
        writer.add_all([owner, manager, peer, title, topic, read, delegate])
        await writer.flush()
        writer.add_all([Assignment(user_id=owner.id, role_id=read.id, is_default=True),
                        Assignment(user_id=manager.id, role_id=delegate.id, is_default=True),
                        Assignment(user_id=peer.id, role_id=delegate.id, is_default=True)])
        agent = Agent(user_id=manager.id, title_id=title.id, code="synthetic-chat-activity-agent",
                      first_name="Synthetic", last_name="Activity", agent_driver="internal")
        writer.add(agent)
        await writer.flush()
        services = {row.code: row for row in await writer.scalars(select(ServiceModel).where(ServiceModel.code.in_(
            ["chat", "process"],
        )))}
        chat = services["chat"]
        connection = Connection(service_id=chat.id, agent_id=agent.id, active=True)
        workflow = ProcessDefinition(service_id=services["process"].id, engine_process_id="synthetic-activity-workflow",
                                     code="synthetic-activity-workflow", label="Synthetic activity process", agent_id=agent.id)
        writer.add_all([connection, workflow])
        await writer.flush()
        process = ProcessRun(process_id=workflow.id, launcher_agent_id=agent.id, engine_code="native",
                             correlation_id="synthetic-chat-activity-run", callback_token="synthetic-never-used-callback",
                             status="success")
        room = Room(connection_id=connection.id, external_id="synthetic-activity", label="Synthetic activity",
                    conversation_type="text", kind="direct")
        other = Room(connection_id=connection.id, external_id="synthetic-private-activity", label="Synthetic private",
                     conversation_type="text", kind="direct")
        person = MessengerUser(service_id=chat.id, external_id=f"user:{owner.id}", display_name="Synthetic reader",
                               galaris_user_id=owner.id)
        actor = MessengerUser(service_id=chat.id, external_id=f"agent:{agent.id}", display_name="Synthetic assistant",
                              is_ai=True, agent_id=agent.id)
        writer.add_all([process, room, other, person, actor])
        await writer.flush()
        writer.add_all([RoomUser(room_id=room.id, user_id=person.id, role="owner"),
                        RoomUser(room_id=room.id, user_id=actor.id), RoomUser(room_id=other.id, user_id=actor.id)])

        def message(name: str, offset: int, *, output: bool = True, pending: bool = False,
                    archived: bool = False, cross_room: bool = False) -> Message:
            scope = other if cross_room else room
            sender = actor if output else person
            return Message(connection_id=connection.id, service_id=chat.id, platform="internal",
                           remote_message_id=name, room_id=scope.external_id, messenger_room_id=scope.id,
                           sender_messenger_user_id=sender.id, messenger_user_id=sender.id, user_id=sender.external_id,
                           text=f"Synthetic turn message {name}", direction="outbound" if output else "inbound",
                           metadata_={"sender_id": sender.external_id, "conversation_output_pending": pending},
                           created_at=stamp + timedelta(seconds=offset), deleted_at=stamp if archived else None)

        question = message("question", 1, output=False)
        partial = message("first confirmed output", 2)
        answer = message("confirmed answer", 3)
        pending = message("unpublished", 4, pending=True)
        archived = message("archived output", 5, archived=True)
        foreign = message("other room output", 6, cross_room=True)
        delivered = ConversationRound(room_id=room.id, topic_id=topic.id, status="SUCCEEDED", delivery_state="DELIVERED",
                                      attempt_count=2, effect_started=True, created_at=stamp,
                                      finished_at=stamp + timedelta(seconds=4), execution_result={
                                          "prompt": trace_secret, "metadata": {"private": trace_secret},
                                          "tools_used": ["search_fixture", "é" * 240], "execution_time": 3.125, "cost": 0.25,
                                      })
        authorization = ConversationRound(room_id=room.id, status="PAUSED", contact_authorization_pending=True,
                                          created_at=stamp - timedelta(seconds=1), execution_result={
                                              "cost": -9, "execution_time": True, "tools_used": {"private": trace_secret},
                                          })
        stopped = ConversationRound(room_id=room.id, status="CANCELLED", created_at=stamp - timedelta(seconds=2))
        response_only = ConversationRound(room_id=room.id, status="WAITING_APPROVAL", response_only=True,
                                          created_at=stamp - timedelta(seconds=3), attempt_count=1)
        hidden = ConversationRound(room_id=other.id, status="PAUSED", created_at=stamp + timedelta(seconds=10),
                                   execution_result={"tools_used": [trace_secret]})
        writer.add_all([question, partial, answer, pending, archived, foreign, delivered, authorization, stopped,
                        response_only, hidden])
        await writer.flush()
        writer.add_all([ConversationProcessLink(round_id=delivered.id, process_run_id=process.id, action_key="launch-once"),
                        ConversationRoundMessage(round_id=delivered.id, message_id=question.id, role="input", sequence=1),
                        ConversationRoundMessage(round_id=delivered.id, message_id=partial.id, role="output",
                                                 response_sequence=1, sequence=1),
                        ConversationRoundMessage(round_id=delivered.id, message_id=answer.id, role="output",
                                                 response_sequence=2, sequence=1)])
        room_id, other_id, member_id, agent_id, delegate_role = room.id, other.id, person.id, agent.id, delegate.id
        round_id, withheld = delivered.id, (pending.id, archived.id, foreign.id)
        ordered_ids = [str(value) for value in (delivered.id, authorization.id, stopped.id, response_only.id)]
        visible_ids = [str(value) for value in (partial.id, answer.id, question.id)]
        response_id, topic_id = str(answer.id), str(topic.id)
        emails = [user.email for user in (owner, manager, peer)]

    async with (
        _standalone(settings.POSTGRES_DB) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
    ):
        async def login(address: str) -> dict[str, str]:
            native.cookies.clear()
            signed = await native.post("/api/auth/login-json", json={"email": address, "password": password})
            assert signed.status_code == 200, signed.text
            return {"Authorization": f"Bearer {signed.json()['access_token']}"}

        own, managed, outsider = [await login(address) for address in emails]
        base = f"/api/chat/rooms/{room_id}"
        url = f"{base}/activity"

        async def same(path: str, headers: dict[str, str], status: int = 200) -> dict:
            oracle = await legacy.get(path, headers=headers)
            assert oracle.status_code == status, oracle.text
            actual = await native.get(path, headers=headers)
            assert actual.status_code == status, (actual.text, oracle.text)
            assert actual.json() == oracle.json(), (actual.text, oracle.text)
            return actual.json()

        path = f"{url}?page_size=1"
        oracle = await legacy.get(path, headers=own)
        assert oracle.status_code == 200, oracle.text
        assert oracle.json()["total"] == 4 and oracle.json()["items"][0]["message_ids"] == visible_ids
        first = await same(path, own)
        assert first["runtime"] is None and first["page_size"] == 1 and first["page"] == 1
        delivered_activity = first["items"][0]
        assert delivered_activity["id"] == ordered_ids[0] and delivered_activity["response_message_id"] == response_id
        assert delivered_activity["topic_id"] == topic_id and delivered_activity["attempt"] == 2
        assert delivered_activity["tools_used"] == ["search_fixture", "é" * 200]
        assert delivered_activity["cost"] == 0.25 and delivered_activity["execution_time"] == 3.125
        assert delivered_activity["effect_started"] and delivered_activity["process_started"]
        assert not delivered_activity["available_actions"] and trace_secret not in str(first)
        rest = await same(f"{url}?page=2&page_size=2", own)
        # page=2,size=2 starts after the first two durable rounds.
        assert [item["id"] for item in rest["items"]] == ordered_ids[2:]
        assert [item["available_actions"] for item in rest["items"]] == [["restart"], ["pause", "stop"]]
        all_rounds = await same(f"{url}?page_size=500", own)
        assert [item["id"] for item in all_rounds["items"]] == ordered_ids
        assert all_rounds["items"][1]["available_actions"] == ["stop"]
        assert all_rounds["items"][1]["cost"] == all_rounds["items"][1]["execution_time"] == 0.0
        assert (await same(f"{url}?page=3&page_size=2", own))["items"] == []
        await same(f"{url}?page=0&page_size=501&agent_id=-1", own, 422)
        assert (await native.get(url)).status_code == 401
        await same(url, managed, 403)
        await same(f"{url}?agent_id={agent_id}", own, 403)
        await same(f"{url}?agent_id={agent_id}", outsider, 403)
        await same(f"{url}?agent_id={agent_id}", managed)
        await same(f"/api/chat/rooms/{other_id}/activity", own, 403)

        # Add legacy inconsistent/unpublished links after verifying exact
        # ordinary payload parity. They must never outrank the visible answer.
        async with committed_database.begin() as writer:
            writer.add_all(ConversationRoundMessage(round_id=round_id, message_id=message_id, role="output",
                                                    response_sequence=index, sequence=1)
                           for index, message_id in enumerate(withheld, 3))
        activity = await native.get(path, headers=own)
        assert activity.status_code == 200 and activity.json() == first
        assert all(str(hidden_id) not in activity.text for hidden_id in withheld)
        messages = await native.get(f"{base}/messages", headers=own)
        assert messages.status_code == 200, messages.text
        assert {item["id"] for item in messages.json()["items"]} == set(visible_ids)

        async with committed_database.begin() as writer:
            await writer.execute(delete(RoomUser).where(RoomUser.room_id == room_id, RoomUser.user_id == member_id))
            await writer.execute(delete(Assignment).where(Assignment.role_id == delegate_role))
        await same(url, own, 403)
        await same(f"{url}?agent_id={agent_id}", managed, 403)
