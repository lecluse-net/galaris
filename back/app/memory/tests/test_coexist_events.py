"""Rust commits through PostgreSQL while the Python HTTP app owns Socket.IO."""

import asyncio
import json
from types import SimpleNamespace
from unittest.mock import AsyncMock
from uuid import uuid4

import pytest
from sqlalchemy import delete, select, text

from app.agent import Agent, Title
from app.lab import wake_queued_run
from app.llm import LLMCall
from app.memory import coexist_events, create_mail_contact
from app.messenger import Capability, facade as messenger, relay_chat_read_marker
from app.topic import TopicCreate, service as topics
from app.work import scheduler
from core import websocket
from core.authorize import Assignment, Privilege, Role, RolePrivilege
from core.database import get_db_session
from core.user import UserModel, create_access_token


@pytest.mark.asyncio
async def test_projection_notices_follow_commit_subscription_and_live_role(committed_database, monkeypatch):
    engine = committed_database.kw["bind"]
    monkeypatch.setattr(coexist_events, "engine", engine)
    async with get_db_session() as db:
        users = [
            UserModel(email=f"{name}@example.org", hashed_password="unused")
            for name in ("directory-owner", "foreign-reader", "directory-manager")
        ]
        reader, manager = Role(code="memory-reader"), Role(code="directory-manager")
        title = Title(label="Contact fixture", gender="X")
        db.add_all([*users, reader, manager, title])
        await db.flush()
        for user, role in zip(users, (reader, reader, manager), strict=True):
            db.add(Assignment(user_id=user.id, role_id=role.id, is_default=True))
        for role, privilege in [(reader, "CHAT_ACCESS"), (reader, "MEMORY_ACCESS"), (reader, "DOCUMENT_ACCESS"), (manager, "MEMORY_ACCESS"), (manager, "AGENT_MANAGE_ALL"),
                                (reader, "PROCESS_READ"), (manager, "PROCESS_READ"),
                                (reader, "GOAL_ACCESS"), (manager, "GOAL_ACCESS"), (manager, "GOAL_CONFIG_ACCESS"),
                                (reader, "WORK_ACCESS"), (manager, "WORK_EDIT"),
                                (reader, "LLM_CALL_ACCESS"), (manager, "LLM_CALL_CONTROL")]:
            code = await db.scalar(select(Privilege.id).where(Privilege.code == privilege))
            db.add(RolePrivilege(role_id=role.id, privilege_id=code))
        agent = Agent(user_id=users[0].id, title_id=title.id, first_name="Private", last_name="Directory",
                      code="test-contact-notifications", agent_driver="internal")
        db.add(agent)
        await db.flush()
        call = LLMCall(agent_id=agent.id, prompt="Synthetic private prompt")
        db.add(call)
        await db.flush()
        contact = await create_mail_contact(
            owner_agent_id=agent.id, display_name="Private contact", email="external@example.org",
        )
        topic = await topics.create(TopicCreate(title="Public theme"))
        assert topic.memory_item_id is not None
        document = uuid4()
        await db.execute(text("INSERT INTO share_configs(id,resource_kind) VALUES(:id,'document')"), {"id":document})
        await db.execute(text("""
            INSERT INTO documents(id,title,provider_code,resource_id,content_hash,share_id,
                                  share_kind,content,owner_user_id)
            VALUES(:id,'Private','native',:resource,'synthetic',:id,'document','<p>Text</p>',:owner)
        """), {"id": document, "resource": str(document), "owner": users[0].id})
    item_id = str(contact.memory_item_id)
    sent = asyncio.Queue()

    async def deliver(event, data, room):
        if event != "welcome":
            sent.put_nowait((room, event, data["data"]))

    # Substitute only the outbound socket transport. Authentication, event
    # subscriptions, authorization and database sessions remain real.
    monkeypatch.setattr(websocket, "_sio", SimpleNamespace(save_session=AsyncMock(), emit=deliver))
    monkeypatch.setattr(websocket, "_connected_identities", {})
    monkeypatch.setattr(websocket, "_event_subscriptions", {})
    events = ["memory.update", "memory.invalidate", "document.create", "document.update", "document.classification", "llm_call.invalidate", "llm_call.delete", "goal.delete", "process_run.create", "process_run.update", "process_run.delete"]
    events.extend(["work.create", "work.update", "work.restore", "work.delete", "goal_settings.update"])
    events.extend(["chat.message", "chat.personal_message", "chat.scope_changed"])
    events.append("memory.delete")
    for sid, user, role in [
        ("owner", users[0], reader), ("unsubscribed", users[0], reader),
        ("foreign", users[1], reader), ("manager", users[2], manager),
    ]:
        token = create_access_token({"sub": user.email, "user_id": user.id, "role_id": role.id})
        assert await websocket._handle_connect(sid, {}, {
            "token": token, "events": [] if sid == "unsubscribed" else events,
        })

    async def publish(connection, name, data, room=None):
        await connection.execute(text("SELECT pg_notify('galaris_realtime', :payload)"), {
            "payload": json.dumps({"name": name, "room": room, "data": data}),
        })

    processed = asyncio.Queue()
    provider = SimpleNamespace(
        mark_read=AsyncMock(), close=AsyncMock(), supports=lambda capability: capability == Capability.UNREAD,
    )
    resolver = AsyncMock(return_value=provider)
    monkeypatch.setattr(messenger, "_resolver", SimpleNamespace(messenger_for_connection=resolver))

    async def relay(user, role, room, message):
        await relay_chat_read_marker(user, role, room, message)
        processed.put_nowait(message)

    await coexist_events.start(read_marker=relay, lab_wake=wake_queued_run)
    try:
        await coexist_events.start()
        await _check_lab_wake(engine, publish, users[0].id, sent, monkeypatch)
        room_id = str(uuid4())
        room = f"ChatRoom:{room_id}"
        refresh = {"room_id": room_id, "message_id": str(uuid4()), "is_new": False}
        topic_refresh = {"room_id": room_id, "is_new": False}
        async with engine.begin() as connection:
            await connection.execute(text("""
                INSERT INTO services(code,label,description,connection_schema)
                VALUES('chat','Chat','','{}') ON CONFLICT(code) DO NOTHING
            """))
            await connection.execute(text("""
                WITH channel AS (
                    INSERT INTO connections(service_id,agent_id,active)
                    SELECT id,:agent,true FROM services WHERE code='chat' RETURNING id,service_id
                ), room AS (
                    INSERT INTO messenger_rooms(id,connection_id,external_id,label,kind,conversation_type)
                    SELECT :room,id,gen_random_uuid()::text,'Synthetic room','direct','text' FROM channel RETURNING id
                ), member AS (
                    INSERT INTO messenger_users(id,service_id,galaris_user_id,external_id)
                    SELECT gen_random_uuid(),service_id,:owner,gen_random_uuid()::text FROM channel RETURNING id
                )
                INSERT INTO messenger_room_users(room_id,user_id,role)
                SELECT room.id,member.id,'owner' FROM room CROSS JOIN member
            """), {"room": room_id, "owner": users[0].id, "agent": agent.id})
            await publish(connection, "chat.message", refresh, f"ChatRoom:{uuid4()}")
            await publish(connection, "chat.message", {**refresh, "is_new": True}, room)
            await publish(connection, "chat.message", {**refresh, "filename": "private"}, room)
            await publish(connection, "chat.personal_message", refresh, room)
            await publish(connection, "chat.message", refresh, room)
            await publish(connection, "chat.scope_changed", {"user_id": users[1].id, "secret": "ignored"})
            await publish(connection, "chat.scope_changed", {"user_id": users[1].id})
        assert await asyncio.wait_for(sent.get(), 3) == (
            "owner", "chat.message", {"room_id": room_id, "is_new": False, "personal_room": True},
        )
        assert await asyncio.wait_for(sent.get(), 3) == ("foreign", "chat.scope_changed", {})
        # A default topic change has no message id. The relay uses the same
        # live room policy and cannot forward a topic or message payload.
        async with engine.begin() as connection:
            await publish(connection, "chat.message", {**topic_refresh, "topic_id": str(topic.id)}, room)
            await publish(connection, "chat.message", topic_refresh, room)
        assert await asyncio.wait_for(sent.get(), 3) == (
            "owner", "chat.message", {"room_id": room_id, "is_new": False, "personal_room": True},
        )
        # A committed marker is a private provider effect. Only the local
        # database may resolve the service, room locator and remote message.
        external, latest, stale = uuid4(), uuid4(), uuid4()
        marker = {"user_id": users[0].id, "role_id": reader.id, "room_id": str(external), "message_id": str(latest)}
        async with engine.begin() as connection:
            channel = await connection.scalar(text("""
                WITH service AS (
                    INSERT INTO services(code,label,description,connection_schema)
                    VALUES('fixture-unread','Synthetic external','','{}') RETURNING id
                )
                INSERT INTO connections(service_id,agent_id,active)
                SELECT id,:agent,true FROM service RETURNING id
            """), {"agent": agent.id})
            await connection.execute(text("""
                INSERT INTO messenger_rooms(id,connection_id,external_id,label,kind,conversation_type)
                VALUES(:room,:channel,'remote-room','External','direct','text')
            """), {"room": external, "channel": channel})
            await connection.execute(text("""
                INSERT INTO messenger_messages(id,connection_id,messenger_room_id,platform,remote_message_id,direction)
                VALUES(:old,:channel,:room,'external','100','inbound'),(:latest,:channel,:room,'external','101','inbound')
            """), {"room": external, "channel": channel, "old": stale, "latest": latest})
            await connection.execute(text("""
                WITH member AS (
                    INSERT INTO messenger_users(id,service_id,galaris_user_id,external_id)
                    SELECT gen_random_uuid(),service_id,:owner,'guest' FROM connections WHERE id=:channel RETURNING id
                )
                INSERT INTO messenger_room_users(room_id,user_id,last_read_message_id,read_through_position)
                SELECT m.messenger_room_id,member.id,m.id,m.journal_position
                FROM member CROSS JOIN messenger_messages m WHERE m.id=:latest
            """), {"owner": users[0].id, "channel": channel, "latest": latest})
            await publish(connection, "chat.read_marker", {**marker, "remote_message_id": "unexpected"})
            await publish(connection, "chat.read_marker", {**marker, "message_id": str(stale)})
            await publish(connection, "chat.read_marker", {**marker, "role_id": manager.id})
            await publish(connection, "chat.read_marker", {**marker, "user_id": users[1].id})
            await publish(connection, "chat.read_marker", marker)
        assert [await asyncio.wait_for(processed.get(), 3) for _ in range(4)] == [stale, latest, latest, latest]
        resolver.assert_awaited_once_with(channel)
        provider.mark_read.assert_awaited_once_with("remote-room", "101")
        provider.close.assert_awaited_once()
        async with engine.begin() as connection:
            await connection.execute(text("DELETE FROM messenger_room_users WHERE room_id=:room"), {"room": external})
            await publish(connection, "chat.read_marker", marker)
        assert await asyncio.wait_for(processed.get(), 3) == latest
        resolver.assert_awaited_once()
        async with engine.begin() as connection:
            await connection.execute(text("DELETE FROM messenger_room_users WHERE room_id=:room"), {"room": room_id})
            await publish(connection, "chat.message", refresh, room)
            await publish(connection, "chat.message", topic_refresh, room)
            await publish(connection, "chat.scope_changed", {"user_id": users[2].id})
        async with engine.begin() as connection:
            await publish(connection, "memory.invalidate", {"scope": "teams", "agent_id": agent.id})
            await publish(connection, "memory.invalidate", {"scope": "teams"})
        refreshed = [await asyncio.wait_for(sent.get(), 3) for _ in range(3)]
        assert {sid for sid, _, _ in refreshed} == {"owner", "foreign", "manager"}
        assert all(name == "memory.invalidate" and payload == {} for _, name, payload in refreshed)
        async with engine.begin() as connection:
            await publish(connection, "goal_settings.update", {"unexpected": True})
            await publish(connection, "goal_settings.update", {})
        sid, name, payload = await asyncio.wait_for(sent.get(), 3)
        assert (sid, name) == ("manager", "goal_settings.update")
        assert "schedule" in payload and "unexpected" not in payload
        work = uuid4()
        async with engine.begin() as connection:
            await connection.execute(text("""
                INSERT INTO work(id,agent_id,label,status,ai,cost)
                VALUES(:id,:agent,'Synthetic Work','SUCCESS',false,0)
            """), {"id": work, "agent": agent.id})
            await publish(connection, "task.create", {"id": str(work)})
            await publish(connection, "task.update", {"id": str(work), "agent_id": agent.id})
            await publish(connection, "task.update", {"id": str(work)})
            await publish(connection, "task.restore", {"id": str(work)})
        for event in ("work.create", "work.update", "work.restore"):
            notices = [await asyncio.wait_for(sent.get(), 3) for _ in range(2)]
            assert {sid for sid, _, _ in notices} == {"owner", "manager"}
            assert all(name == event and payload["id"] == str(work) and payload["agent_id"] == agent.id
                       for _, name, payload in notices)
        async with engine.begin() as connection:
            await connection.execute(text("UPDATE work SET deleted_at=now() WHERE id=:id"), {"id": work})
            await publish(connection, "task.delete", {"id": str(work)})
        tombstones = [await asyncio.wait_for(sent.get(), 3) for _ in range(2)]
        assert {sid for sid, _, _ in tombstones} == {"owner", "manager"}
        assert all(name == "work.delete" and payload["id"] == str(work) and payload["agent_id"] == agent.id
                   for _, name, payload in tombstones)
        run = uuid4()
        async with engine.begin() as connection:
            await connection.execute(text("""
                INSERT INTO share_configs(id,resource_kind) VALUES(:id,'process')
            """), {"id": run})
            await connection.execute(text("""
                INSERT INTO services(code,label,description,connection_schema)
                VALUES('n8n','n8n','','{}') ON CONFLICT(code) DO NOTHING
            """))
            await connection.execute(text("""
                WITH definition AS (
                    INSERT INTO process_definitions(agent_id,service_id,engine_process_id,label,share_id,share_kind)
                    SELECT :agent,id,:workflow,'Synthetic workflow',:run,'process'
                    FROM services WHERE code='n8n' RETURNING id
                )
                INSERT INTO process_runs(id,process_id,launcher_agent_id,engine_code,correlation_id,callback_token,status,launch_snapshot)
                SELECT :run,id,:agent,'n8n',:workflow,'test-only','waiting','{}' FROM definition
            """), {"run": run, "workflow": str(run), "agent": agent.id})
            await publish(connection, "process_run.create", {"id": str(run), "status": "waiting", "secret": "denied"})
            await publish(connection, "process_run.create", {"id": str(run), "status": "waiting"})
        created = [await asyncio.wait_for(sent.get(), 3) for _ in range(2)]
        assert {sid for sid, _, _ in created} == {"owner", "manager"}
        assert all(name == "process_run.create" and payload == {"id": str(run), "status": "waiting"}
                   for _, name, payload in created)
        async with engine.begin() as connection:
            await connection.execute(text("UPDATE process_runs SET status='success' WHERE id=:id"), {"id": run})
            await publish(connection, "process_run.delete", {"id": str(run), "launcher_agent_id": agent.id})
            await publish(connection, "process_run.update", {"id": str(run), "status": "success"})
        updated = [await asyncio.wait_for(sent.get(), 3) for _ in range(2)]
        assert {sid for sid, _, _ in updated} == {"owner", "manager"}
        assert all(name == "process_run.update" and payload["status"] == "success" for _, name, payload in updated)

        goal = uuid4()
        async with engine.begin() as connection:
            await connection.execute(text("""
                INSERT INTO goals(id,agent_id,title,description,tracking_document_id,deleted_at)
                VALUES(:id,:agent,'Synthetic Goal','<p>Objective</p>',:tracking,now())
            """), {"id": goal, "agent": agent.id, "tracking": document})
            await publish(connection, "goal.delete", {"id": str(uuid4())})
            await publish(connection, "goal.delete", {"id": str(goal), "agent_id": agent.id})
            await publish(connection, "goal.delete", {"id": str(goal)})
        goal_events = [await asyncio.wait_for(sent.get(), 3) for _ in range(2)]
        assert {sid for sid, _, _ in goal_events} == {"owner", "manager"}
        for _, name, payload in goal_events:
            assert name == "goal.delete"
            assert payload == {"id": str(goal), "agent_id": agent.id, "referrer_agent_id": None}
        async with engine.begin() as connection:
            await publish(connection, "llm_call.invalidate", {"id": str(uuid4())})
            await publish(connection, "llm_call.invalidate", {"id": str(call.id), "prompt": "not allowed"})
            await publish(connection, "llm_call.invalidate", {"id": str(call.id)})
        calls = [await asyncio.wait_for(sent.get(), 3) for _ in range(2)]
        assert {sid for sid, _, _ in calls} == {"owner", "manager"}
        assert all(name == "llm_call.invalidate" and payload == {} for _, name, payload in calls)
        async with engine.begin() as connection:
            await connection.execute(text("UPDATE llm_calls SET deleted_at=now() WHERE id=:id"), {"id": call.id})
            await publish(connection, "llm_call.invalidate", {"id": str(call.id)})
            await publish(connection, "llm_call.delete", {"id": str(call.id)})
        deleted = [await asyncio.wait_for(sent.get(), 3) for _ in range(2)]
        assert {sid for sid, _, _ in deleted} == {"owner", "manager"}
        assert all(name == "llm_call.delete" and payload == {"id": str(call.id)} for _, name, payload in deleted)
        async with engine.connect() as connection:
            await publish(connection, "memory.invalidate", {"agent_id": agent.id})
            await connection.rollback()
        async with engine.begin() as connection:
            await publish(connection, "memory.update", {"id": item_id, "body": "must be ignored"})
            await publish(connection, "memory.update", {"id": item_id})
        delivered = [await asyncio.wait_for(sent.get(), 3) for _ in range(2)]
        assert {sid for sid, _, _ in delivered} == {"owner", "manager"}
        for _, name, payload in delivered:
            assert name == "memory.update" and payload["id"] == item_id
            assert payload["owner_agent_id"] == agent.id
            assert set(payload) == {
                "id", "owner_agent_id", "owner_user_id", "node_kind", "revision",
                "lock_version", "media_type", "content_profile", "content_profile_version",
            }

        note = str(uuid4())
        forgotten = {"id": note, "personal": True}
        async with engine.begin() as connection:
            await connection.execute(text("""
                INSERT INTO memory_items(id,owner_agent_id,resource_id,revision,title,search_text,content_hash,read_only)
                VALUES (:id,:agent,'synthetic',4,'Private note','Private note',repeat('0',64),true)
            """), {"id": note, "agent": agent.id})
            await publish(connection, "memory.delete", forgotten)
            await publish(connection, "memory.delete", {**forgotten, "id": item_id})
            await publish(connection, "memory.invalidate", {"agent_id": agent.id})
        barrier = [await asyncio.wait_for(sent.get(), 3) for _ in range(2)]
        assert all(name == "memory.invalidate" for _, name, _ in barrier)
        async with engine.begin() as connection:
            await connection.execute(text("""
                UPDATE memory_items SET deleted_at=now(),deleted_by=:owner,resource_id='forgotten',
                    title='Forgotten memory',search_text='',content='',lock_version=2 WHERE id=:id
            """), {"id": note, "owner": users[0].id})
            await publish(connection, "memory.delete", {"id": note, "survivor": uuid4().hex})
            await publish(connection, "memory.delete", {**forgotten, "owner_agent_id": agent.id})
            await publish(connection, "memory.delete", forgotten)
        deletions = [await asyncio.wait_for(sent.get(), 3) for _ in range(2)]
        assert {sid for sid, _, _ in deletions} == {"owner", "manager"}
        assert all(name == "memory.delete" and payload == {
            "id": note, "owner_agent_id": agent.id, "owner_user_id": None, "node_kind": "memory",
            "revision": 4, "lock_version": 2, "media_type": "text/markdown",
            "content_profile": "rich-text", "content_profile_version": None,
        } for _, name, payload in deletions)

        update = {"id": str(document), "node_kind": "document"}
        async with engine.begin() as connection:
            await publish(connection, "document.update", {**update, "content": "untrusted"})
            await publish(connection, "document.update", update)
        assert await asyncio.wait_for(sent.get(), 3) == ("owner", "document.update", update)

        async with engine.begin() as connection:
            await publish(connection, "document.update", {
                **update, "owner_user_id": users[1].id, "owner_agent_id": None,
                "revision": 8, "lock_version": 9, "media_type": "text/html",
                "content_profile": "document", "content_profile_version": 1,
            })
        sid, name, payload = await asyncio.wait_for(sent.get(), 3)
        assert (sid, name, payload["id"]) == ("owner", "document.update", str(document))
        assert payload["owner_user_id"] == users[0].id
        assert payload["revision"] == payload["lock_version"] == 1
        assert "refresh_metadata" not in payload
        async with engine.begin() as connection:
            await publish(connection, "document.create", update)
            await publish(connection, "document.create", {**payload, "owner_user_id": users[1].id})
        assert await asyncio.wait_for(sent.get(), 3) == ("owner", "document.create", payload)

        async with engine.begin() as connection:
            await connection.execute(text("UPDATE documents SET lock_version=4 WHERE id=:id"), {"id": document})
            for version in (3, 4):
                await publish(connection, "document.update", {**payload, "lock_version": version})
        burst = [await asyncio.wait_for(sent.get(), 3) for _ in range(2)]
        assert burst == [("owner", "document.update", {**payload, "lock_version": v}) for v in (3, 4)]

        classification = {
            "user_id":users[0].id, "tag_ids":[str(uuid4()) for _ in range(99)],
            "document_ids":[str(document)], "tags_changed":False, "list_changed":True,
        }
        async with engine.begin() as connection:
            await publish(connection, "document.classification", {**classification, "title":"unexpected"})
            await publish(connection, "document.classification", classification)
        assert await asyncio.wait_for(sent.get(), 3) == ("owner", "document.classification", classification)

        topic_id = str(topic.memory_item_id)
        async with engine.begin() as connection:
            await publish(connection, "memory.update", {"id": topic_id})
        delivered = [await asyncio.wait_for(sent.get(), 3) for _ in range(3)]
        assert {sid for sid, _, _ in delivered} == {"owner", "foreign", "manager"}
        for _, name, payload in delivered:
            assert name == "memory.update" and payload["id"] == topic_id
            assert payload["owner_agent_id"] is None and payload["owner_user_id"] is None

        async with engine.begin() as connection:
            await connection.execute(delete(RolePrivilege).where(RolePrivilege.role_id == reader.id))
            await publish(connection, "chat.scope_changed", {"user_id": users[0].id})
            await publish(connection, "memory.update", {"id": topic_id})
            await publish(connection, "memory.invalidate", {"agent_id": agent.id})
            await publish(connection, "document.update", update)
            await publish(connection, "document.classification", classification)
            await publish(connection, "goal.delete", {"id": str(goal)})
            await connection.execute(text("DELETE FROM process_runs WHERE id=:id"), {"id": run})
            await publish(connection, "process_run.delete", {"id": str(run), "launcher_agent_id": agent.id})
        sid, name, payload = await asyncio.wait_for(sent.get(), 3)
        assert (sid, name, payload["id"]) == ("manager", "memory.update", topic_id)
        assert await asyncio.wait_for(sent.get(), 3) == ("manager", "memory.invalidate", {})
        sid, name, payload = await asyncio.wait_for(sent.get(), 3)
        assert (sid, name, payload["id"]) == ("manager", "goal.delete", str(goal))
        assert await asyncio.wait_for(sent.get(), 3) == (
            "manager", "process_run.delete", {"id": str(run), "launcher_agent_id": agent.id},
        )
        async with engine.begin() as connection:
            await connection.execute(text("UPDATE topics SET deleted_at=now() WHERE id=:id"), {"id": topic.id})
            await publish(connection, "memory.update", {"id": topic_id})
        with pytest.raises(TimeoutError):
            await asyncio.wait_for(sent.get(), .2)
    finally:
        await coexist_events.stop()
    assert not coexist_events.running()


async def _check_lab_wake(engine, publish, user_id, sent, monkeypatch):
    dataset, run, done, cancelled = uuid4(), uuid4(), uuid4(), uuid4()
    async with engine.begin() as connection:
        await connection.execute(text("""
            INSERT INTO lab_evaluation_datasets(id,mechanism,name) VALUES(:dataset,'planner','Synthetic wake')
        """), {"dataset": dataset})
        await connection.execute(text("""
            INSERT INTO lab_evaluation_runs(id,dataset_id,status,phase,cancel_requested)
            VALUES (:run,:dataset,'queued','execution',false),
                   (:done,:dataset,'completed','judgment',false),
                   (:cancelled,:dataset,'queued','execution',true)
        """), {"run": run, "dataset": dataset, "done": done, "cancelled": cancelled})

    with monkeypatch.context() as worker:
        wake = asyncio.Event()
        worker.setattr(scheduler, "_loop", asyncio.get_running_loop())
        worker.setattr(scheduler, "_wake_event", wake)
        worker.setattr(scheduler, "_work_pending", False)
        async with engine.connect() as connection:
            await publish(connection, "lab.wake", {"id": str(run)})
            await connection.rollback()
        async with engine.begin() as connection:
            for stale in (done, cancelled, uuid4()):
                await publish(connection, "lab.wake", {"id": str(stale)})
            await publish(connection, "lab.wake", {"id": str(run), "phase": "judgment"})
            await publish(connection, "lab.wake", {"id": str(run)}, "ChatRoom:invalid")
            # An authorized event behind the hints is a barrier for the same queue.
            await publish(connection, "chat.scope_changed", {"user_id": user_id})
        assert await asyncio.wait_for(sent.get(), 3) == ("owner", "chat.scope_changed", {})
        assert not wake.is_set()

        for phase in ("execution", "judgment"):
            wake.clear()
            async with engine.begin() as connection:
                await connection.execute(text("""
                    UPDATE lab_evaluation_runs SET phase=:phase WHERE id=:run
                """), {"phase": phase, "run": run})
                await publish(connection, "lab.wake", {"id": str(run)})
            await asyncio.wait_for(wake.wait(), 3)
            assert sent.empty()
