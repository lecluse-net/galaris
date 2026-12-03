"""Reopen a durable Chat execution through the supervisor's actual HTTP path."""

from datetime import datetime, timedelta, timezone
from uuid import uuid4

import httpx
import pytest
from sqlalchemy import delete, select, update
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from app.agent.models import Agent, AgentTeam, Title
from app.connection import Connection
from app.conversation.models import ConversationRound, ConversationRoundMessage, ConversationTaskLink
from app.llm.models import LLMCall, LLMCallEvent
from app.messenger.models import Attachment, File, Message, MessengerUser, PermissionDecision, Room, RoomUser
from app.services import ServiceModel
from app.task.models import Task, TaskAttempt, TaskStatus
from app.topic.models import Topic
from core.authorize import Assignment, Privilege, Role
from core.database import middleware as database_middleware
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.storage import StoredFile
from core.team import TeamModel, TeamUserModel
from core.user.models import User
from core.user.user_service import encrypt_password


@pytest.mark.asyncio
async def test_round_panel_reopens_only_under_current_management(
    committed_database: async_sessionmaker[AsyncSession], monkeypatch: pytest.MonkeyPatch,
) -> None:
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    password = "Synthetic round readers password 250"
    stamp = datetime(2026, 8, 24, 9, 0, tzinfo=timezone.utc)
    at = lambda offset: stamp + timedelta(seconds=offset)
    secrets = ("synthetic-private-checkpoint", "synthetic-private-admission", "synthetic-private-storage-key",
               "synthetic-private-provider-url", "synthetic-private-contact-key", "synthetic-private-message-metadata")
    async with committed_database.begin() as writer:
        privileges = {row.code: row for row in await writer.scalars(select(Privilege).where(Privilege.code.in_((
            "CONVERSATION_ACCESS", "CONVERSATION_CONTROL", "CHAT_ACCESS", "AGENT_MANAGE_ALL",
        ))))}
        role = Role(code="synthetic-panel-read", privileges=[privileges["CONVERSATION_ACCESS"]])
        member_role = Role(code="synthetic-panel-member", privileges=[privileges["CHAT_ACCESS"], privileges["CONVERSATION_ACCESS"]])
        manager_role = Role(code="synthetic-panel-global", privileges=[privileges["CONVERSATION_CONTROL"], privileges["AGENT_MANAGE_ALL"]])
        hashed = encrypt_password(password)
        owner, peer, admin, denied = [
            User(email=f"synthetic-panel-{kind}@example.com", hashed_password=hashed, is_active=True, language="en")
            for kind in ("owner", "peer", "admin", "denied")
        ]
        title = Title(label="Synthetic panel agent title", gender="X")
        team = TeamModel(name="Synthetic panel dialogue")
        topic = Topic(title="Synthetic supervision topic")
        writer.add_all([owner, peer, admin, denied, role, member_role, manager_role, title, team, topic])
        await writer.flush()
        writer.add_all(Assignment(user_id=user.id, role_id=assigned.id, is_default=True)
                       for user, assigned in ((owner, role), (peer, member_role), (admin, manager_role)))
        agents = [Agent(user_id=user.id, title_id=title.id, code=f"synthetic-panel-agent-{index}",
                        first_name=f"Synthetic {index}", last_name="Assistant", agent_driver="internal")
                  for index, user in enumerate((owner, peer))]
        writer.add_all(agents)
        await writer.flush()
        writer.add_all([AgentTeam(agent_id=agents[0].id, team_id=team.id), TeamUserModel(team_id=team.id, user_id=peer.id)])
        chat = await writer.scalar(select(ServiceModel).where(ServiceModel.code == "chat"))
        assert chat is not None
        connections = [Connection(service_id=chat.id, agent_id=agent.id, active=True) for agent in agents]
        member = MessengerUser(service_id=chat.id, external_id=f"user:{peer.id}", display_name="Synthetic room member",
                               galaris_user_id=peer.id)
        contact = MessengerUser(service_id=chat.id, external_id="synthetic-contact", display_name="Synthetic contact")
        assistant = MessengerUser(service_id=chat.id, external_id=f"agent:{agents[0].id}",
                                  display_name="Synthetic assistant", agent_id=agents[0].id, is_ai=True)
        task = Task(agent_id=agents[0].id, label="Synthetic admitted work", objective="<p>Synthetic objective</p>",
                    status=TaskStatus.SUCCESS, data={"_startup_timing":{"enqueued_at":at(1).isoformat()}})
        foreign_task = Task(agent_id=agents[1].id, label="Synthetic foreign Task must not be hydrated",
                            objective="<p>Another Agent's work</p>", status=TaskStatus.SUCCESS)
        writer.add_all([*connections, member, contact, assistant, task, foreign_task])
        await writer.flush()
        room, other = [
            Room(connection_id=connection.id, external_id=f"synthetic/étape {index}", label=f"Synthetic panel room {index}",
                 conversation_type="text", kind="direct")
            for index, connection in enumerate(connections)
        ]
        writer.add_all([room, other])
        await writer.flush()
        writer.add_all([RoomUser(room_id=room.id, user_id=member.id, role="owner"),
                        RoomUser(room_id=room.id, user_id=assistant.id)])
        result = {"messages":[{"type":"tool","tool_name":"fixture_search","arguments":{"q":"toy"}}],
                  "system_prompt":"Synthetic supervisor-only prompt", "tools_used":["fixture_search"], "cost":0.25}
        round_ = ConversationRound(room_id=room.id, topic_id=topic.id, requester_user_id=peer.id,
                                   created_at=stamp, finished_at=at(8), status="SUCCEEDED", language="en",
                                   delivery_state="DELIVERED", execution_result=result, attempt_count=2, effect_started=True,
                                   last_error="stale failed attempt must be masked", encrypted_checkpoint=secrets[0],
                                   process_launch_admission={"private":secrets[1]}, contact_permission_key=secrets[4])
        hidden = ConversationRound(room_id=other.id, topic_id=topic.id, status="FAILED",
                                   last_error="Synthetic other agent failure", execution_result={"answer":"Private alternate round"})
        permission = PermissionDecision(agent_id=agents[0].id, approver_user_id=owner.id, permission_key=secrets[4],
                                        question="Synthetic external contact consent", allowed=True)
        attempt = TaskAttempt(task_id=task.id, phase="EXEC", worker_id="synthetic", attempt_number=1,
                              lease_token=uuid4(), status="SUCCESS", data={"claimed_at":at(3).isoformat()})
        writer.add_all([round_, hidden, permission, attempt])
        await writer.flush()

        def message(name: str, offset: int, *, author: MessengerUser = member, output: bool = False,
                    room_: Room = room, connection: Connection = connections[0], **fields: object) -> Message:
            return Message(connection_id=connection.id, service_id=chat.id, platform="internal",
                           remote_message_id=name, messenger_room_id=room_.id, room_id=room_.external_id,
                           user_id=author.external_id if not output else member.external_id,
                           direction="outbound" if output else "inbound", text=name,
                           created_at=at(offset), **fields)

        late = message("Synthetic later input", 2)
        early = message("Synthetic earlier contact input", 1, author=contact, metadata_={
            "sender_profile":{"verified":True, "display":"Synthetic profile", "ignore":[secrets[5]]},
            "resource_uris":["document://synthetic-ref", False], "private":secrets[5],
        })
        first_answer = message("Synthetic prior answer", 6, output=True)
        answer = message("Synthetic canonical answer", 7, output=True)
        deleted = message("Synthetic archived input", 3, deleted_at=stamp)
        foreign = message("Synthetic foreign Input must not be hydrated", 9, room_=other, connection=connections[1])
        attachment = File(connection_id=connections[0].id, name="Synthetic provider name",
                          mime_type="text/plain", size_bytes=9, kind="other", remote_url=f"https://example.test/{secrets[3]}")
        writer.add_all([late, early, first_answer, answer, deleted, foreign, attachment])
        await writer.flush()
        writer.add_all([Attachment(message_id=early.id, file_id=attachment.id, position=0),
                        StoredFile(id=attachment.id, name="Synthetic renamed file.txt", media_type="text/plain",
                                   size_bytes=9, sha256="0" * 64, storage_key=secrets[2]),
                        ConversationTaskLink(round_id=round_.id, task_id=task.id, action_key="start",
                                             notification_state="UNKNOWN", notification_error="Synthetic unknown receipt",
                                             notification_attempt_count=2),
                        ConversationTaskLink(round_id=round_.id, task_id=foreign_task.id, action_key="reassigned")])
        for indexed, item in enumerate((late, early, deleted), 1):
            writer.add(ConversationRoundMessage(round_id=round_.id, message_id=item.id, sequence=indexed, role="input"))
        for indexed, item in enumerate((first_answer, answer), 1):
            writer.add(ConversationRoundMessage(round_id=round_.id, message_id=item.id, sequence=indexed,
                                               response_sequence=indexed, role="output"))
        first_call = LLMCall(conversation_round_id=round_.id, agent_id=agents[0].id, purpose="agent.dispatch",
                             started_at=at(1), completed_at=at(2), duration=1, deleted_at=stamp)
        answer_call = LLMCall(conversation_round_id=round_.id, agent_id=agents[0].id, purpose="conversation.text",
                              started_at=at(3), completed_at=at(6), duration=3)
        foreign_call = LLMCall(conversation_round_id=round_.id, agent_id=agents[1].id, purpose="conversation.text",
                               started_at=stamp, first_output_at=stamp, completed_at=at(1), duration=1)
        writer.add_all([first_call, answer_call, foreign_call])
        await writer.flush()
        writer.add_all(LLMCallEvent(call_id=answer_call.id, sequence=index, created_at=at(seconds),
                                   payload={"kind":"message", "message":{"type":"text", "content":content}})
                       for index, (seconds, content) in enumerate(((4, " "), (5, "Synthetic output")), 1))
        room_id, round_id, hidden_id, foreign_msg = room.id, round_.id, hidden.id, foreign.id
        topic_id, task_id, permission_id, attachment_id = map(str, (topic.id, task.id, permission.id, attachment.id))
        owner_id, role_id, emails = owner.id, role.id, [user.email for user in (owner, peer, admin, denied)]

    async with (
        _standalone(settings.POSTGRES_DB) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
    ):
        async def login(address: str) -> dict[str, str]:
            native.cookies.clear()
            signed = await native.post("/api/auth/login-json", json={"email":address,"password":password})
            assert signed.status_code == 200, signed.text
            return {"Authorization":f"Bearer {signed.json()['access_token']}"}

        async def same(path: str, headers: dict[str, str], status: int = 200) -> dict:
            baseline = await legacy.get(path, headers=headers)
            actual = await native.get(path, headers=headers)
            assert baseline.status_code == status and actual.status_code == status, (baseline.text, actual.text)
            assert actual.json() == baseline.json(), (actual.text, baseline.text)
            return actual.json()

        owner_auth, peer_auth, admin_auth, denied_auth = [await login(email) for email in emails]
        path = f"/api/conversations/rounds/{round_id}"
        old, new = await legacy.get(path), await native.get(path)
        assert old.status_code == new.status_code == 401
        await same(path, denied_auth, 403)
        await same(path, peer_auth, 404)  # Having the topic, team and being a room owner is not Agent management.
        activity = await native.get(f"/api/chat/rooms/{room_id}/activity", headers=peer_auth)
        assert activity.status_code == 200 and str(round_id) in activity.text
        assert result["system_prompt"] not in activity.text
        detail = await same(path, owner_auth)
        assert detail == await same(path, admin_auth)
        assert detail["topic_id"] == topic_id and detail["requester_user_id"] is None
        assert detail["response_text"] == "Synthetic canonical answer" and detail["last_error"] is None
        assert detail["execution_result"] == result
        assert [item["text"] for item in detail["rendered_input"]] == [
            "Synthetic earlier contact input", "Synthetic later input",
        ]
        file = detail["rendered_input"][0]["attachments"][0]
        assert file["name"] == "Synthetic renamed file.txt"
        assert file["uri"] == f"chat://synthetic%2F%C3%A9tape%200/{attachment_id}"
        assert detail["rendered_input"][0]["resource_uris"] == ["document://synthetic-ref"]
        assert detail["contact_authorization"] == {
            "permission_id":permission_id, "allowed":True, "manager_user_id":owner_id, "external_id":"synthetic-contact",
            "display_name":"Synthetic contact", "profile":{"verified":True, "display":"Synthetic profile"},
        }
        assert detail["execution_timing"]["first_output_seconds"] == 4
        assert detail["execution_timing"]["call_seconds_before_output"] == 3
        assert detail["execution_timing"]["between_calls_seconds"] == 1
        assert [item["task_id"] for item in detail["task_startup_timings"]] == [task_id]
        assert detail["task_startup_timings"][0]["queue_wait_upper_bound_seconds"] == 2
        assert detail["unknown_notifications"][0]["target_id"] == task_id
        assert all(secret not in str(detail) for secret in secrets)
        hidden_path = f"/api/conversations/rounds/{hidden_id}"
        await same(hidden_path, owner_auth, 404)
        assert (await same(hidden_path, peer_auth))["last_error"] == "Synthetic other agent failure"
        await same(f"/api/conversations/rounds/{uuid4()}", owner_auth, 404)

        async with committed_database.begin() as writer:
            # A corrupt cross-room pointer must not carry foreign text into this room's supervision.
            writer.add(ConversationRoundMessage(round_id=round_id, message_id=foreign_msg, sequence=3,
                                               response_sequence=3, role="output"))
        response = await native.get(path, headers=owner_auth)
        assert response.status_code == 200 and response.json() == detail
        async with committed_database.begin() as writer:
            await writer.execute(delete(Assignment).where(Assignment.user_id == owner_id, Assignment.role_id == role_id))
        await same(path, owner_auth, 403)
        async with committed_database.begin() as writer:
            await writer.execute(update(Room).where(Room.id == room_id).values(deleted_at=stamp))
        await same(path, admin_auth, 404)
