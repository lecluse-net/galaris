"""Verify the shipped deferred Galaris Skill across real Task claims and replay."""

import asyncio
import json
from unittest.mock import AsyncMock
from uuid import uuid4

import pytest
from aiohttp import web
from sqlalchemy import select

from app.agent.contracts import LEGACY_LOCAL_READ_TASK_ADMISSION, LEGACY_TASK_CATALOGUE_TRACE_KEY, LEGACY_TASK_SKILL_TRACE_KEY
from app.agent.models import Agent, Title
from app.connection import Connection
from app.connection.facade import set_connection_function_state
from app.harness import rust_driver, rust_task_loop
from app.harness.skills import LEGACY_GALARIS_READ, read_skill_resource, skill_guide_instructions
from app.llm import LlmProfile
from app.llm.models import LLMCall
from app.llm.provider_models import LLM, LLMProvider
from app.services import list_available_connection_functions, sync_integrated_service_connections
from app.services.models import TaskMcpReceipt
from app.skill import skill_service, storage
from app.task import scheduler, task_service
from app.task.models import Task, TaskAttempt, TaskStatus
from app.task.schemas import TaskCreate
from core.native_runtime import RuntimeFeature, runtime_binary
from core.user import UserModel
from core.util import get_encryption_service
from tests import conftest as inference_fixtures


responses_sse = inference_fixtures.responses_sse
chat_completions_sse = inference_fixtures.chat_completions_sse


@pytest.mark.asyncio
@pytest.mark.parametrize(("provider_code", "read", "revoke"), [
    pytest.param("openai-api", False, None, id="openai-replay"),
    pytest.param("openai-api", False, "skill", id="openai-skill-revoked"),
    pytest.param("gemini", False, None, id="gemini-replay"),
    pytest.param("gemini", False, "skill", id="gemini-skill-revoked"),
    pytest.param("gemini", True, None, id="gemini-read-replay"),
    pytest.param("gemini", True, "read", id="gemini-read-revoked"),
    pytest.param("deepseek", False, None, id="deepseek-replay"),
    pytest.param("deepseek", False, "skill", id="deepseek-skill-revoked"),
])
async def test_default_galaris_deferred_skill_uses_the_legacy_wire_without_replaying_actions(
    inference_db, monkeypatch, unused_tcp_port, responses_sse, chat_completions_sse, provider_code, read, revoke,
) -> None:
    assert runtime_binary(RuntimeFeature.LEGACY_GALARIS_SKILL_TASK_ADMISSION) is not None
    db = inference_db
    assert not rust_driver.settings.is_dev
    gemini = provider_code == "gemini"
    deepseek = provider_code == "deepseek"
    base_path = "/v1beta/openai" if gemini else "/v1"
    provider = await db.scalar(select(LLMProvider).where(LLMProvider.catalog_code == provider_code))
    if provider is None:
        provider = LLMProvider(name="Synthetic Skill provider", catalog_code=provider_code)
        db.add(provider)
    provider.base_url = f"http://127.0.0.1:{unused_tcp_port}{base_path}"
    provider.api_key = get_encryption_service().encrypt("synthetic-skill-key")
    provider.is_active = True
    model_name = {"openai-api": "gpt-4.1", "gemini": "gemini-2.5-flash", "deepseek": "deepseek-v4-pro"}[provider_code]
    model = LLM(provider=provider, code=f"skill-run-{uuid4().hex}", llm_name=model_name, label="Synthetic Skill model")
    requester = UserModel(email=f"skill-task-{uuid4().hex}@example.test", hashed_password="unused")
    db.add_all([model, requester])
    await db.flush()
    profile = LlmProfile(label="Synthetic Skill profile", text_standard_llm_id=model.id,
                         text_standard_reasoning_effort="low" if gemini else "none" if deepseek else None)
    db.add(profile)
    await db.flush()
    agent = Agent(
        code=f"skill-task-{uuid4().hex}", first_name="Synthetic", last_name="Worker",
        title=Title(label="Synthetic", gender="F"), agent_driver="internal", user_id=requester.id, profile_id=profile.id,
    )
    db.add(agent)
    await db.flush()
    await sync_integrated_service_connections(agent.id)
    read_connection = None
    for connection_id in await db.scalars(select(Connection.id).where(Connection.agent_id == agent.id)):
        inventory = await list_available_connection_functions(connection_id)
        for item in inventory["functions"]:
            if item["source"] == "native" and item["effective"]:
                if read and item["name"] == "task_get":
                    read_connection = connection_id
                    continue
                await set_connection_function_state(connection_id, item["name"], "disabled", commit=False)
    # Do not configure or enable a Skill just for the test. The shipped
    # default must be deferred, naturally authorized, and the only one.
    skill = await skill_service.get_by_code("galaris")
    assert skill is not None and skill.global_enabled
    assert await skill_service.get_assigned_codes(agent.id) == ["galaris"]
    assert storage.runtime_loading("galaris") == "deferred"
    target_label = "Synthetic completed inventory"
    target_uri = None
    if read:
        assert read_connection is not None
        target = Task(label=target_label, objective="Existing synthetic observation.", status=TaskStatus.SUCCESS,
                      agent_id=agent.id, requester_user_id=requester.id)
        db.add(target)
        await db.flush()
        target_uri = f"galaris://task/{target.id}"
    await db.commit()

    section = "Long-term memory"
    guide = skill_guide_instructions("galaris", storage.read_text("galaris", "SKILL.md"), LEGACY_GALARIS_READ)
    chapter = read_skill_resource("galaris", section=section)
    answer = "The synthetic Task used the authorized memory guide."
    calls = []
    planned_calls = [
        ("load_capability", "load-galaris", {"id": "galaris"}),
        ("load_capability", "repeat-galaris", {"id": "galaris"}),
        (LEGACY_GALARIS_READ, "read-galaris", {"section": section}),
    ]
    if target_uri is not None:
        planned_calls.append(("task_get", "read-synthetic-task", {"task_id": target_uri}))
    request_count = len(planned_calls) + 1

    async def generation(incoming):
        body = await incoming.json()
        assert incoming.headers["Authorization"] == "Bearer synthetic-skill-key"
        index = len(calls)
        calls.append(body)
        assert body["stream"] is True and body["model"] == model.llm_name
        assert [tool["name"] for tool in body["tools"]] == ["load_capability"]
        [loader] = body["tools"]
        assert loader["strict"] is True and loader["parameters"]["required"] == ["id"]
        assert set(loader["parameters"]["properties"]) == {"id"}
        assert "capability:deferred_capabilities" in body["instructions"]
        assert f"- galaris: {storage.inspect('galaris').description}" in body["instructions"]
        assert "galaris-lab:" not in body["instructions"] and guide not in body["instructions"]
        revealed = [item for item in body["input"] if item.get("type") == "additional_tools"]
        receipts = [item for item in body["input"] if item.get("type") == "function_call_output"]
        if index == 0:
            assert not revealed and not receipts
        else:
            [addition] = revealed
            assert addition["role"] == "developer"
            [reader] = addition["tools"]
            assert reader["name"] == LEGACY_GALARIS_READ and reader["strict"] is False
            assert "Exact available resource paths: SKILL.md." in reader["description"]
            assert set(reader["parameters"]["properties"]) == {"path", "section"}
            assert reader["parameters"]["properties"]["section"]["enum"][0] == ""
            assert section in reader["parameters"]["properties"]["section"]["enum"]
            assert receipts[0]["call_id"] == "load-galaris"
            assert json.loads(receipts[0]["output"]) == {"instructions": guide}
            receipt_position = body["input"].index(receipts[0])
            assert body["input"][receipt_position + 1] == addition
            assert body["instructions"] == calls[0]["instructions"]
        if index >= 2:
            assert receipts[1]["call_id"] == "repeat-galaris"
            assert "is already active" in json.loads(receipts[1]["output"])["error"]
        if index == 3:
            assert receipts[2]["call_id"] == "read-galaris" and receipts[2]["output"] == chapter
        if index < 3:
            name, call_id, arguments = planned_calls[index]
            output = [{
                "type": "function_call", "status": "completed", "id": f"tool-{index}",
                "call_id": call_id, "name": name, "arguments": json.dumps(arguments),
            }]
        else:
            assert index == 3
            output = [{"type": "message", "id": "answer", "role": "assistant", "status": "completed",
                       "content": [{"type": "output_text", "annotations": [], "text": answer}]}]
        wire = responses_sse({
            "id": f"skills-{index}", "object": "response", "model": body["model"], "created_at": 1,
            "status": "completed", "output": output, "usage": {"input_tokens": 2, "output_tokens": 3, "total_tokens": 5},
        })
        return web.Response(text=wire, content_type="text/event-stream")

    async def generation_chat(incoming):
        body = await incoming.json()
        index = len(calls)
        calls.append(body)
        assert incoming.headers["Authorization"] == "Bearer synthetic-skill-key"
        assert body["stream"] is True and body["model"] == model_name
        if gemini:
            assert body["reasoning_effort"] == "low"
        else:
            assert body["thinking"] == {"type": "disabled"} and "reasoning_effort" not in body
        assert "input" not in body and "additional_tools" not in json.dumps(body)
        tools = [entry["function"] for entry in body["tools"]]
        assert [tool["name"] for tool in tools] == [
            "load_capability", *(["task_get"] if read else []), *([LEGACY_GALARIS_READ] if index else []),
        ]
        assert tools[0]["parameters"]["required"] == ["id"]
        instruction = body["messages"][0]
        assert "capability:deferred_capabilities" in instruction["content"] and guide not in instruction["content"]
        receipts = [item for item in body["messages"] if item.get("role") == "tool"]
        assert len(receipts) == index
        if index:
            assert section in tools[-1]["parameters"]["properties"]["section"]["enum"]
            assert body["tools"][:-1] == calls[0]["tools"]
            assert receipts[0]["tool_call_id"] == "load-galaris"
            assert json.loads(receipts[0]["content"]) == {"instructions": guide}
            assert instruction == calls[0]["messages"][0]
        if index >= 2:
            assert receipts[1]["tool_call_id"] == "repeat-galaris"
            assert "is already active" in json.loads(receipts[1]["content"])["error"]
        if index >= 3:
            assert receipts[2]["tool_call_id"] == "read-galaris" and receipts[2]["content"] == chapter
        if read and index == 4:
            assert receipts[3]["tool_call_id"] == "read-synthetic-task" and target_label in receipts[3]["content"]
        if index == len(planned_calls):
            wire = chat_completions_sse(model.llm_name, text=answer)
        else:
            name, call_id, arguments = planned_calls[index]
            wire = chat_completions_sse(model.llm_name, tool=(name, call_id, json.dumps(arguments)))
        return web.Response(text=wire, content_type="text/event-stream")

    async def run_task(task_id):
        claim = await scheduler._claim_specific(task_id, priority=0)
        assert claim is not None
        await scheduler._run_claimed_action(claim[0], claim[1], claim[-1])

    boundary = asyncio.Event()
    relay = rust_task_loop.relay_native_turn
    settle = AsyncMock(wraps=rust_task_loop.settle_skill)
    monkeypatch.setattr(rust_task_loop, "settle_skill", settle)

    async def hold(*args, **kwargs):
        result = await relay(*args, **kwargs)
        if not kwargs["replay"] and len(calls) == request_count and not boundary.is_set():
            # The model's answer and all earlier Skill receipts are durable,
            # but this worker has not acknowledged the final Task checkpoint.
            boundary.set()
            await asyncio.Future()
        return result

    monkeypatch.setattr(rust_task_loop, "relay_native_turn", hold)
    server = web.Application()
    server.router.add_post("/v1/responses", generation)
    server.router.add_post("/v1/chat/completions", generation_chat)
    server.router.add_post("/v1beta/openai/chat/completions", generation_chat)
    runner = web.AppRunner(server, handler_cancellation=True)
    await runner.setup()
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        task = await task_service.create(TaskCreate(
            label="Synthetic deferred Skill consultation", objective=(
                "<p>Read the Galaris guide on long-term memory.</p>" + (f"<p>Then read {target_uri}.</p>" if target_uri else "")
            ),
            agent_id=agent.id, forced_route="EXEC", forced_effort="standard",
        ), requester_user_id=requester.id)
        await run_task(task.id)
        await db.refresh(task)
        dispatched = task.get_dispatch_result()
        assert task.status is TaskStatus.DISPATCH and dispatched is not None
        assert dispatched.driver_code == "internal" and dispatched.decision.route == "EXEC"
        worker = asyncio.create_task(run_task(task.id))
        observed = asyncio.create_task(boundary.wait())
        try:
            async with asyncio.timeout(25):
                await asyncio.wait({worker, observed}, return_when=asyncio.FIRST_COMPLETED)
            await db.refresh(task)
            assert boundary.is_set() and not worker.done(), (task.last_error, task.get_execution_result())
        finally:
            observed.cancel()
            worker.cancel()
            await asyncio.gather(observed, worker, return_exceptions=True)
        await db.refresh(task)
        assert worker.cancelled() and task.lease_token is None
        assert [item.args[2] for item in settle.await_args_list] == ["load_capability", "load_capability", LEGACY_GALARIS_READ]
        if revoke == "skill":
            await skill_service.set_agent_authorization(skill.id, agent.id, "disabled")
            await db.commit()
        elif revoke == "read":
            assert read_connection is not None
            await set_connection_function_state(read_connection, "task_get", "ask", commit=False)
            await db.commit()
        await run_task(task.id)
        await db.refresh(task)
        await db.refresh(agent)
        assert agent.agent_driver == "internal" and settle.await_count == 3 and len(calls) == request_count
        attempts = await db.scalars(select(TaskAttempt).where(TaskAttempt.task_id == task.id).order_by(TaskAttempt.attempt_number))
        [original, reopened] = [item.data["agent_run"] for item in attempts if "agent_run" in item.data]
        assert original["task_admission"] == LEGACY_LOCAL_READ_TASK_ADMISSION
        assert original["configured_driver_code"] == "internal" and len(original[LEGACY_TASK_SKILL_TRACE_KEY]) == 64
        assert {**original, "attempt_id": reopened["attempt_id"]} == reopened
        if read:
            assert original[LEGACY_TASK_CATALOGUE_TRACE_KEY]["names"] == ["task_get"]
            [receipt] = (await db.scalars(select(TaskMcpReceipt).where(TaskMcpReceipt.task_id == task.id))).all()
            assert receipt.acknowledged and receipt.tool_name == "task_get"
        persisted = (await db.scalars(select(LLMCall).where(LLMCall.task_id == task.id))).all()
        assert len(persisted) == request_count and all(str(call.task_attempt_id) == original["attempt_id"] for call in persisted)
        assert all(call.provider_code == provider_code and call.effective_model == model.llm_name for call in persisted)
        if revoke:
            assert task.status is TaskStatus.ERROR
            assert answer not in (task.execution_result or {}).get("result", "")
        else:
            result = task.get_execution_result()
            assert task.status is TaskStatus.SUCCESS and result is not None and result.result == answer
            assert result.metadata["driver_code"] == rust_driver.RUST_HARNESS.code and result.usage.requests == request_count
    finally:
        await runner.cleanup()
