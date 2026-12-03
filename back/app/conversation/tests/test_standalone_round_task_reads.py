"""Exercise saved Task reads through the installed autonomous Chat HTTP runtime."""

import asyncio
import json
from uuid import uuid4

import pytest
from aiohttp import web
from sqlalchemy import select, text

from app.agent import ExecutionResult
from app.connection import Connection
from app.connection.facade import set_connection_function_state
from app.conversation.models import ConversationRound
from app.llm.models import LLMCall
from app.messenger import create_internal_room
from app.messenger.models import Message
from app.services.models import Service
from app.skill.models import AgentSkill, Skill
from app.task.models import Task, TaskStatus
from core.authorize import Assignment, Privilege, Role
from core.database import get_db_session
from core.user.user_service import encrypt_password
from core.util import get_encryption_service
from tests.conftest import responses_sse  # noqa: F401

from .test_standalone_round import _standalone
from .test_standalone_round_openrouter import KEY, MODEL, completed, configure_openrouter
from .test_standalone_round_tool_set import COSTS, LOAD, SKILLS, function_response, tool_exchange

GET = "task_get"
LIST = "task_list"
QUESTION = "Read the sample Task outcome, then check what is active in this room."
OLD_RESULT = "The synthetic sample contained twelve folded pages."
NEW_RESULT = "The revised synthetic sample contained twenty folded pages."
ANSWER = "The sample contained twelve folded pages and this room has one active Task."


@pytest.mark.asyncio
@pytest.mark.parametrize("outcome", ["ok", "grant_revoked", "list_moved"])
async def test_standalone_chat_task_reads_preserve_and_reauthorize_the_original_receipts(
    committed_database, monkeypatch, unused_tcp_port_factory, responses_sse, outcome,
):
    provider_port = unused_tcp_port_factory()
    password = "Synthetic autonomous Chat Task reads"
    async with get_db_session() as db:
        agent, owner, _, model, _ = await configure_openrouter(db, provider_port)
        grants = list(await db.scalars(select(Privilege).where(Privilege.code.in_(("CHAT_ACCESS", "CHAT_SEND")))))
        assert {grant.code for grant in grants} == {"CHAT_ACCESS", "CHAT_SEND"}
        role = Role(code=f"fixture-task-reads-{uuid4().hex[:8]}", privileges=grants)
        db.add(role)
        owner.email = owner.email.replace("@example.test", "@example.com")
        owner.hashed_password = encrypt_password(password)
        await db.flush()
        db.add(Assignment(user_id=owner.id, role_id=role.id, is_default=True))
        installed = list(await db.execute(select(Skill.code, AgentSkill).join(
            AgentSkill, AgentSkill.skill_id == Skill.id,
        ).where(
            Skill.code.in_(SKILLS), Skill.owner_agent_id.is_(None), Skill.system.is_(True),
            Skill.enabled.is_(True), Skill.deleted_at.is_(None), AgentSkill.agent_id == agent.id,
        )))
        assert {code for code, _ in installed} == set(SKILLS)
        for _, override in installed:
            override.active = True
        account = (await db.scalars(select(Connection).join(Service).where(
            Connection.agent_id == agent.id, Service.code == "task", Connection.active,
        ))).one()
        for tool in (GET, LIST):
            await set_connection_function_state(account.id, tool, "enabled", commit=False)
        room = await create_internal_room(actor_user_id=owner.id, agent_id=agent.id, label="Active sample room")
        elsewhere = await create_internal_room(actor_user_id=owner.id, agent_id=agent.id, label="Sample archive room")
        assert room is not None and elsewhere is not None and room.id != elsewhere.id
        old_task = Task(
            label="Synthetic prior sample", status=TaskStatus.SUCCESS, agent_id=agent.id,
            requester_user_id=owner.id, messenger_connection_id=elsewhere.connection_id,
            message_platform="internal", message_group_id=str(elsewhere.id),
        )
        old_task.set_execution_result(ExecutionResult(prompt="Count sample pages.", result=OLD_RESULT))
        active_task = Task(
            label="Synthetic pending inventory", status=TaskStatus.EXEC, paused=True, agent_id=agent.id,
            requester_user_id=owner.id, messenger_connection_id=room.connection_id,
            message_platform="internal", message_group_id=str(room.id),
        )
        closed_task = Task(
            label="Synthetic closed check", status=TaskStatus.SUCCESS, agent_id=agent.id,
            requester_user_id=owner.id, messenger_connection_id=room.connection_id,
            message_platform="internal", message_group_id=str(room.id),
        )
        other_active = Task(
            label="Synthetic pending archive check", status=TaskStatus.EXEC, paused=True, agent_id=agent.id,
            requester_user_id=owner.id, messenger_connection_id=elsewhere.connection_id,
            message_platform="internal", message_group_id=str(elsewhere.id),
        )
        db.add_all([old_task, active_task, closed_task, other_active])
        await db.flush()
        room_id, other_room_id, old_id, active_id = room.id, elsewhere.id, old_task.id, active_task.id
        account_id, agent_id, owner_id, email, model_id = account.id, agent.id, owner.id, owner.email, model.id
        database = await db.scalar(text("SELECT current_database()"))
        await db.commit()
    assert database is not None
    monkeypatch.setenv("PATH", "/nonexistent")

    get_args = {"task_id": f"galaris://task/{old_id}"}
    list_args = {"active_only": True, "limit": 10}
    second_entered, second_release = asyncio.Event(), asyncio.Event()
    final_entered, final_release = asyncio.Event(), asyncio.Event()
    requests = []
    first_output = None

    async def upstream(request):
        nonlocal first_output
        request_body = await request.json()
        requests.append(request_body)
        slot = len(requests)
        assert request.headers["Authorization"] == f"Bearer {KEY}"
        assert request_body["model"] == MODEL and request_body["reasoning"] == {"effort": "low"}
        assert request_body["stream"] is True and request_body["store"] is False
        if slot <= 2:
            tools = {item["name"]: item["parameters"] for item in request_body["tools"]}
            # Knowledge reading needs the Documentation grant, intentionally
            # disabled here. Other packaged Skills are available via the loader.
            assert set(tools) == {GET, LIST, LOAD} and len(request_body["tools"]) == 3
            assert request_body["parallel_tool_calls"] is False
            assert tools[GET]["required"] == ["task_id"]
            assert tools[GET]["properties"] == {"task_id": {"type": "string"}}
            assert tools[LIST]["properties"] == {
                "active_only": {"type": "boolean", "default": False},
                "limit": {"type": "integer", "default": 10},
            }
            if slot == 1:
                assert request_body["input"][-1] == {"role": "user", "content": QUESTION}
                terminal = function_response(1, GET, get_args)
            else:
                first_output = request_body["input"][-1]["output"]
                saved = json.loads(first_output)
                assert saved["id"] == str(old_id) and saved["resource_uri"] == get_args["task_id"]
                assert saved["result"] == OLD_RESULT and saved["status"] == "SUCCESS"
                assert request_body["input"][-2:] == tool_exchange(1, GET, get_args, first_output)
                second_entered.set()
                await second_release.wait()
                terminal = function_response(2, LIST, list_args)
        else:
            assert slot == 3 and outcome != "grant_revoked"
            assert "tools" not in request_body and "parallel_tool_calls" not in request_body
            assert request_body["input"][-4:-2] == tool_exchange(1, GET, get_args, first_output)
            output = request_body["input"][-1]["output"]
            assert request_body["input"][-2:] == tool_exchange(2, LIST, list_args, output)
            item, = json.loads(output)
            assert item["id"] == str(active_id) and item["resource_uri"] == f"galaris://task/{active_id}"
            assert item["status"] == "EXEC" and item["conversation_scope_match"] is True and "result" not in item
            final_entered.set()
            await final_release.wait()
            terminal = completed("synthetic-task-reads-final", ANSWER, cost=COSTS[2])
        return web.Response(content_type="text/event-stream", text=responses_sse(terminal))

    async def wait_round(expected):
        async with asyncio.timeout(16):
            while True:
                async with committed_database.begin() as writer:
                    row = await writer.scalar(select(ConversationRound).where(ConversationRound.room_id == room_id))
                    if row is not None and row.status in {"SUCCEEDED", "ERROR_RESOLVED"}:
                        assert row.status == expected, row.last_error
                        return row
                await asyncio.sleep(.05)

    app = web.Application()
    app.router.add_post("/api/v1/responses", upstream)
    runner = web.AppRunner(app, handler_cancellation=True)
    await runner.setup()
    await web.TCPSite(runner, "127.0.0.1", provider_port).start()
    try:
        async with _standalone(unused_tcp_port_factory(), database) as native:
            login = await native.post("/api/auth/login-json", json={"email": email, "password": password})
            assert login.status_code == 200, login.text
            headers = {"Authorization": f"Bearer {login.json()['access_token']}"}
            sent = await native.post(f"/api/chat/rooms/{room_id}/messages", headers=headers,
                                     json={"text": QUESTION, "client_message_id": str(uuid4())})
            assert sent.status_code == 201, sent.text
            await asyncio.wait_for(second_entered.wait(), 12)
            async with get_db_session() as db:
                checkpoint = (await db.scalars(select(ConversationRound).where(
                    ConversationRound.room_id == room_id,
                ))).one()
                saved = json.loads(get_encryption_service().decrypt(checkpoint.encrypted_checkpoint))
                assert [entry["request"]["name"] for entry in saved["effects"]] == [GET]
                assert saved["effects"][0]["receipt"]["result"] == json.loads(first_output)
                if outcome == "grant_revoked":
                    await set_connection_function_state(account_id, GET, "ask")
                else:
                    original = await db.get(Task, old_id)
                    assert original is not None
                    original.set_execution_result(ExecutionResult(prompt="Count sample pages again.", result=NEW_RESULT))
                    await db.commit()
            second_release.set()
            if outcome != "grant_revoked":
                await asyncio.wait_for(final_entered.wait(), 12)
                if outcome == "list_moved":
                    async with get_db_session() as db:
                        active = await db.get(Task, active_id)
                        assert active is not None
                        active.message_group_id = str(other_room_id)
                        await db.commit()
                final_release.set()
            result = await wait_round("SUCCEEDED" if outcome == "ok" else "ERROR_RESOLVED")

        async with committed_database.begin() as writer:
            calls = list(await writer.scalars(select(LLMCall).where(LLMCall.conversation_round_id == result.id)))
            outbound = list(await writer.scalars(select(Message).where(
                Message.messenger_room_id == room_id, Message.direction == "outbound",
            )))
        assert len(calls) == len(requests) == (2 if outcome == "grant_revoked" else 3)
        assert all(call.status == "completed" and call.llm_id == model_id and call.provider_code == "openrouter"
                   and call.agent_id == agent_id and call.requester_user_id == owner_id for call in calls)
        assert sorted(call.inference_cost for call in calls) == pytest.approx(COSTS[:len(calls)])
        if outcome == "ok":
            assert [reply.text for reply in outbound] == [ANSWER]
            assert result.execution_result["tools_used"] == [GET, LIST]
            assert result.execution_result["usage"]["requests"] == 3
            assert result.encrypted_checkpoint is None and result.attempt_count == 1
        else:
            assert not outbound
    finally:
        second_release.set()
        final_release.set()
        await runner.cleanup()
