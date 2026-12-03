"""A stand-alone Chat can reopen a personal conversation without running Python."""

from datetime import datetime, timedelta, timezone
from uuid import uuid4

import pytest
from sqlalchemy import delete, select

from app.agent.models import Agent, AgentTeam, Title
from app.connection import Connection
from app.messenger.models import Attachment, File, Interaction, Message, MessengerUser, Room, RoomUser
from app.services import ServiceModel
from core.authorize import Assignment, Privilege, Role
from core.authorize.models import RolePrivilege
from core.http.tests.test_native_http import _standalone
from core.params.models import Param
from core.settings import settings
from core.storage.models import StoredFile
from core.team import TeamModel, TeamUserModel
from core.user.models import User
from core.user.user_service import encrypt_password


ROOT = "/api/chat"


@pytest.mark.asyncio
async def test_standalone_personal_chat_reopens_the_canonical_room(committed_database):
    key = uuid4().hex[:8]
    password = "Synthetic tracing laboratory 27"
    stamp = datetime(2026, 12, 1, 8, 30, tzinfo=timezone.utc)
    async with committed_database.begin() as writer:
        privileges = {item.code: item for item in (await writer.scalars(select(Privilege).where(
            Privilege.code.in_(["CHAT_ACCESS", "CHAT_IMPERSONATE", "PERMISSION_DECIDE"]),
        ))).all()}
        read = Role(code=f"fixture-chat-read-{key}", privileges=[privileges["CHAT_ACCESS"]])
        manage = Role(code=f"fixture-chat-manage-{key}",
                      privileges=[privileges[code] for code in ("CHAT_ACCESS", "CHAT_IMPERSONATE")])
        unauthorized = Role(code=f"fixture-chat-no-read-{key}")
        approval = Role(code=f"fixture-chat-approve-{key}", privileges=[privileges["PERMISSION_DECIDE"]])
        owner = User(email=f"fixture-chat-owner-{key}@example.com", is_active=True,
                     language="en", hashed_password=encrypt_password(password))
        stranger = User(email=f"fixture-chat-stranger-{key}@example.com", is_active=True,
                        language="en", hashed_password=encrypt_password(password))
        blocked = User(email=f"fixture-chat-blocked-{key}@example.com", is_active=True,
                       language="en", hashed_password=encrypt_password(password))
        team = TeamModel(name=f"Synthetic room team {key}")
        title = Title(label=f"Synthetic room title {key}", gender="X")
        writer.add_all([read, manage, unauthorized, approval, owner, stranger, blocked, team, title])
        await writer.flush()
        diagram = {"schema_version": "galaris.bpmn/v1", "nodes": [
            {"id": "start", "kind": "start", "title": "Synthetic start", "config": {}, "x": 0, "y": 0},
            {"id": "end", "kind": "end", "title": "Synthetic end", "config": {}, "x": 0, "y": 0},
        ], "flows": [{"id": "finish", "source": "start", "target": "end", "condition": None}]}
        writer.add_all([
            Assignment(user_id=owner.id, role_id=read.id, is_default=True),
            Assignment(user_id=owner.id, role_id=manage.id),
            Assignment(user_id=owner.id, role_id=approval.id),
            Assignment(user_id=stranger.id, role_id=manage.id, is_default=True),
            Assignment(user_id=blocked.id, role_id=unauthorized.id, is_default=True),
            TeamUserModel(team_id=team.id, user_id=owner.id),
        ])
        agent = Agent(user_id=stranger.id, code=f"fixture-room-agent-{key}", title_id=title.id,
                      first_name="Synthetic", last_name="Observer", agent_driver="internal")
        writer.add(agent)
        await writer.flush()
        writer.add(AgentTeam(agent_id=agent.id, team_id=team.id))
        service = (await writer.scalars(select(ServiceModel).where(ServiceModel.code == "chat"))).one()
        connection = Connection(service_id=service.id, agent_id=agent.id, active=True)
        writer.add(connection)
        await writer.flush()
        room = Room(connection_id=connection.id, external_id="synthetic / room", label="Lab",
                    conversation_type="text", kind="direct", updated_at=stamp)
        other = Room(connection_id=connection.id, external_id="synthetic-hidden", label="Private room",
                     conversation_type="text", kind="direct", updated_at=stamp)
        person = MessengerUser(service_id=service.id, external_id=f"user:{owner.id}", display_name="Reader")
        peer = MessengerUser(service_id=service.id, external_id=f"agent:{agent.id}",
                             display_name="Observer", is_ai=True, agent_id=agent.id)
        writer.add_all([room, other, person, peer])
        await writer.flush()
        writer.add_all([RoomUser(room_id=room.id, user_id=person.id, role="owner",
                                  custom_label="Private label", muted=True),
                        RoomUser(room_id=room.id, user_id=peer.id),
                        RoomUser(room_id=other.id, user_id=peer.id)])
        old = Message(connection_id=connection.id, service_id=service.id, platform="internal",
                      remote_message_id="old", direction="inbound", room_id=room.external_id,
                      user_id=person.external_id, messenger_room_id=room.id, text="Older",
                      sender_messenger_user_id=person.id, created_at=stamp)
        second = Message(connection_id=connection.id, service_id=service.id, platform="internal",
                         remote_message_id="second", direction="inbound", room_id=room.external_id,
                         user_id=person.external_id, messenger_room_id=room.id, text="A @task note",
                         sender_messenger_user_id=person.id, created_at=stamp + timedelta(seconds=1))
        presentation_id = str(uuid4())
        sent = Message(connection_id=connection.id, service_id=service.id, platform="internal",
                       remote_message_id="delivery", direction="outbound", room_id=room.external_id,
                       messenger_room_id=room.id, user_id=person.external_id, reply_to="second",
                       sender_messenger_user_id=peer.id, metadata_={
                           "sender_id": peer.external_id,
                           "galaris.mcp-presentations/v1": [{
                               "id": presentation_id, "source": "Synthetic measurements",
                               "connection_id": connection.id, "service_id": service.id,
                               "tool_name": "readings", "resource_uri": None,
                               "table": {"title": "Readings", "columns": ["Sensor"], "rows": [["C"]]},
                               "internal_only": "must not be serialized",
                           }],
                       },
                       text="", status="delivered", created_at=stamp + timedelta(seconds=2))
        pending = Message(connection_id=connection.id, service_id=service.id, platform="internal",
                          remote_message_id="pending", direction="outbound", room_id=room.external_id,
                          messenger_room_id=room.id, sender_messenger_user_id=peer.id,
                          metadata_={"sender_id": peer.external_id, "conversation_output_pending": True},
                          counts_as_unread=False, text="Not committed for display", created_at=stamp + timedelta(seconds=3))
        file = File(connection_id=connection.id, external_identifier="fixture-file",
                    name="Ancien nom.txt", mime_type="text/plain", size_bytes=12, kind="other",
                    remote_url="https://example.invalid/never-sent")
        writer.add_all([old, second, sent, pending, file])
        await writer.flush()
        writer.add_all([
            Attachment(message_id=sent.id, position=0, file_id=file.id),
            StoredFile(id=file.id, name="Récit.txt", media_type="text/plain", size_bytes=12,
                       sha256="d" * 64, backend="disk", storage_key=f"synthetic-{key}"),
            Interaction(reference=key.upper(), kind="tool_action_authorization", agent_id=agent.id,
                        connection_id=connection.id, service_id=service.id, room_id=str(room.id),
                        user_id=person.external_id, title="Synthetic permission", body="Read the report",
                        options=[{"id": "yes", "label": "Read", "aliases": ["private-alias"]}],
                        metadata_={"_body_html": "<p>Not visible in this role</p>", "private": "do not show",
                                   "_authorization_process_diagram": diagram},
                        prompt_message_id=str(sent.id)),
        ])
        room_id, other_id, file_id, agent_id, team_id = room.id, other.id, file.id, agent.id, team.id
        member_id, owner_id, old_id, second_id, sent_id = person.id, owner.id, old.id, second.id, sent.id
        read_role, decision = read.id, privileges["PERMISSION_DECIDE"].id
        emails = [person.email for person in (owner, stranger, blocked)]

    async with _standalone(settings.POSTGRES_DB) as native:
        async def login(email):
            native.cookies.clear()
            response = await native.post("/api/auth/login-json", json={"email": email, "password": password})
            assert response.status_code == 200, response.text
            return {"Authorization": f"Bearer {response.json()['access_token']}"}

        async def read(path, headers, status=200, **params):
            response = await native.get(f"{ROOT}{path}", headers=headers, params=params)
            assert response.status_code == status, (path, response.text)
            return response.json()

        mine, manager, denied = [await login(email) for email in emails]
        native.cookies.clear()
        # This is the first read the store needs for opening the normal Chat catalogue.
        listing = await read("/rooms", mine, include_external="false", page_size=1, search="Private")
        assert listing["total"] == 1 and listing["page"] == 1 and listing["page_size"] == 1
        assert listing["items"][0]["id"] == str(room_id)
        assert listing["items"][0]["label"] == "Private label"
        assert listing["items"][0]["members"] == []
        assert listing["items"][0]["last_message"]["id"] == str(sent_id)
        assert listing["items"][0]["pending_question_without_deadline"] is False
        flags = await read("/status", mine)
        assert flags == {
            "enabled": True, "chat_enabled": True, "max_attachment_bytes": 1_000_000_000,
            "page_sizes": [10, 20, 50, 100, 500],
        }
        async with committed_database.begin() as writer:
            writer.add(RolePrivilege(role_id=read_role, privilege_id=decision))
        assert (await read(f"/rooms/{room_id}", mine))["pending_question_without_deadline"] is True
        permitted = (await read(f"/rooms/{room_id}/messages", mine))["items"][-1]["interaction"]
        assert permitted["can_answer"] and permitted["body_html"] == "<p>Not visible in this role</p>"
        assert permitted["process_diagram"] == diagram
        async with committed_database.begin() as writer:
            await writer.execute(delete(RolePrivilege).where(RolePrivilege.role_id == read_role,
                                                             RolePrivilege.privilege_id == decision))
            await writer.merge(Param(name="MESSENGER_ENABLED_CHANNELS", value="[]"))
            await writer.merge(Param(name="MESSENGER_CONTENT_MAX_MB", value="17"))
        assert await read("/status", mine) == {
            "enabled": True, "chat_enabled": False, "max_attachment_bytes": 17_000_000,
            "page_sizes": [10, 20, 50, 100, 500],
        }
        assert (await native.get(f"{ROOT}/rooms")).status_code == 401
        await read("/rooms", denied, 403)
        await read(f"/rooms/{other_id}", mine, 403)
        await read(f"/rooms/{room_id}", manager, 403)
        await read(f"/rooms/{room_id}/messages", mine, 403, agent_id=agent_id)
        delegated = await read(f"/rooms/{room_id}/messages", manager, agent_id=agent_id)
        assert [item["is_mine"] for item in delegated["items"]] == [False, False, True]
        detail = await read(f"/rooms/{room_id}", mine)
        assert detail["writable"] is True and detail["muted"] is True
        assert detail["messenger_active"] is False
        assert detail["unread_count"] == 1
        assert detail["pending_question_without_deadline"] is False
        assert {member["display_name"] for member in detail["members"]} == {"Reader", "Observer"}
        commands = await read(f"/rooms/{room_id}/commands", mine)
        assert commands == {"commands": ["task", "exec", "plan", "standard", "high", "effort", "approve", "deep"]}
        recent = await read(f"/rooms/{room_id}/messages", mine, page_size=2)
        assert recent["total"] == 3 and recent["provider_history"] is False
        assert [item["id"] for item in recent["items"]] == [str(second_id), str(sent_id)]
        user_note, delivery = recent["items"]
        assert user_note["is_mine"] and user_note["text"] == "A note"
        assert not delivery["is_mine"] and delivery["status"] == "delivered"
        assert delivery["reply_to"] == "second" and delivery["text"] == ""
        assert delivery["interaction"]["is_authorization"] is True
        assert delivery["interaction"]["can_answer"] is False
        assert delivery["interaction"]["body_html"] is None
        assert delivery["interaction"].get("process_diagram") is None
        assert delivery["interaction"]["options"] == [{"id": "yes", "label": "Read"}]
        assert delivery["mcp_presentations"][0]["id"] == presentation_id
        assert "internal_only" not in delivery["mcp_presentations"][0]
        assert delivery["mcp_presentations"][0]["id"] == presentation_id
        assert "internal_only" not in delivery["mcp_presentations"][0]
        assert delivery["interaction"]["is_authorization"] is True
        assert delivery["interaction"]["can_answer"] is False
        assert delivery["interaction"]["body_html"] is None
        assert delivery["interaction"]["options"] == [{"id": "yes", "label": "Read"}]
        assert delivery["files"] == [{
            "id": str(file_id), "uri": f"chat://synthetic%20%2F%20room/{file_id}",
            "name": "Récit.txt", "mime_type": "text/plain", "size_bytes": 12, "kind": "other",
        }]
        previous = await read(f"/rooms/{room_id}/messages", mine, page=2, page_size=2)
        assert [item["id"] for item in previous["items"]] == [str(old_id)]
        assert not (await read("/rooms", mine, page=2, page_size=1))["items"]
        await read("/rooms", mine, 422, page_size=501)
        assert (await native.post(f"{ROOT}/rooms", headers=mine, json={"agent_id":agent_id})).status_code == 403
        assert (await native.delete(f"{ROOT}/rooms", headers=mine)).status_code == 405

        async with committed_database.begin() as writer:
            await writer.execute(delete(TeamUserModel).where(TeamUserModel.team_id == team_id,
                                                            TeamUserModel.user_id == owner_id))
        history = await read(f"/rooms/{room_id}", mine)
        assert history["writable"] is False and history["agent_active"] is True
        assert [member["display_name"] for member in history["members"]] == ["Reader"]
        await read(f"/rooms/{room_id}/commands", mine, 403)
        assert (await read(f"/rooms/{room_id}/messages", mine, page_size=2)) == recent
        async with committed_database.begin() as writer:
            await writer.execute(delete(RoomUser).where(RoomUser.room_id == room_id, RoomUser.user_id == member_id))
        await read(f"/rooms/{room_id}/messages", mine, 403)
        assert (await read("/rooms", mine))["total"] == 0
