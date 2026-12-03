"""Verify the shipped deferred Galaris Skill across real Task claims and replay."""

import asyncio
import json
from unittest.mock import AsyncMock
from uuid import uuid4

import pytest
from aiohttp import web
from sqlalchemy import select

from app.agent.contracts import LEGACY_LOCAL_READ_TASK_ADMISSION, LEGACY_TASK_SKILL_TRACE_KEY
from app.agent.models import Agent, Title
from app.connection import Connection
from app.connection.facade import set_connection_function_state
from app.harness import rust_driver, rust_task_loop
from app.harness.skills import LEGACY_GALARIS_READ, read_skill_resource, skill_guide_instructions
from app.llm import LlmProfile
from app.llm.models import LLMCall
from app.llm.provider_models import LLM, LLMProvider
from app.services import list_available_connection_functions, sync_integrated_service_connections
from app.skill import skill_service, storage
from app.task import scheduler, task_service
from app.task.models import TaskAttempt, TaskStatus
from app.task.schemas import TaskCreate
from core.native_runtime import RuntimeFeature, runtime_binary
from core.user import UserModel
from core.util import get_encryption_service
from tests import conftest as inference_fixtures


responses_sse = inference_fixtures.responses_sse


@pytest.mark.asyncio
@pytest.mark.parametrize("revoke", [False, True])
async def test_default_galaris_deferred_skill_uses_the_legacy_wire_without_replaying_actions(
    inference_db, monkeypatch, unused_tcp_port, responses_sse, revoke,
) -> None:
    assert runtime_binary(RuntimeFeature.LEGACY_GALARIS_SKILL_TASK_ADMISSION) is not None
    db = inference_db
    assert not rust_driver.settings.is_dev
    provider = await db.scalar(select(LLMProvider).where(LLMProvider.catalog_code == "openai-api"))
    if provider is None:
        provider = LLMProvider(name="Synthetic Skill provider", catalog_code="openai-api")
        db.add(provider)
    provider.base_url = f"http://127.0.0.1:{unused_tcp_port}/v1"
    provider.api_key = get_encryption_service().encrypt("synthetic-skill-key")
    provider.is_active = True
    model = LLM(provider=provider, code=f"skill-run-{uuid4().hex}", llm_name="gpt-4.1", label="Synthetic Skill model")
    requester = UserModel(email=f"skill-task-{uuid4().hex}@example.test", hashed_password="unused")
    db.add_all([model, requester])
    await db.flush()
    profile = LlmProfile(label="Synthetic Skill profile", text_standard_llm_id=model.id)
    db.add(profile)
    await db.flush()
    agent = Agent(
        code=f"skill-task-{uuid4().hex}", first_name="Synthetic", last_name="Worker",
        title=Title(label="Synthetic", gender="F"), agent_driver="internal", user_id=requester.id, profile_id=profile.id,
    )
    db.add(agent)
    await db.flush()
    await sync_integrated_service_connections(agent.id)
    for connection_id in await db.scalars(select(Connection.id).where(Connection.agent_id == agent.id)):
        inventory = await list_available_connection_functions(connection_id)
        for item in inventory["functions"]:
            if item["source"] == "native" and item["effective"]:
                await set_connection_function_state(connection_id, item["name"], "disabled", commit=False)
    # Do not configure or enable a Skill just for the test. The shipped
    # default must be deferred, naturally authorized, and the only one.
    skill = await skill_service.get_by_code("galaris")
    assert skill is not None and skill.global_enabled
    assert await skill_service.get_assigned_codes(agent.id) == ["galaris"]
    assert storage.runtime_loading("galaris") == "deferred"
    await db.commit()

    section = "Long-term memory"
    guide = skill_guide_instructions("galaris", storage.read_text("galaris", "SKILL.md"), LEGACY_GALARIS_READ)
    chapter = read_skill_resource("galaris", section=section)
    answer = "The synthetic Task used the authorized memory guide."
    calls = []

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
            name, call_id, arguments = (
                ("load_capability", "load-galaris", {"id": "galaris"}),
                ("load_capability", "repeat-galaris", {"id": "galaris"}),
                (LEGACY_GALARIS_READ, "read-galaris", {"section": section}),
            )[index]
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
        if not kwargs["replay"] and len(calls) == 4 and not boundary.is_set():
            # The model's answer and all earlier Skill receipts are durable,
            # but this worker has not acknowledged the final Task checkpoint.
            boundary.set()
            await asyncio.Future()
        return result

    monkeypatch.setattr(rust_task_loop, "relay_native_turn", hold)
    server = web.Application()
    server.router.add_post("/v1/responses", generation)
    runner = web.AppRunner(server, handler_cancellation=True)
    await runner.setup()
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        task = await task_service.create(TaskCreate(
            label="Synthetic deferred Skill consultation", objective="<p>Read the Galaris guide on long-term memory.</p>",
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
        if revoke:
            await skill_service.set_agent_authorization(skill.id, agent.id, "disabled")
            await db.commit()
        await run_task(task.id)
        await db.refresh(task)
        await db.refresh(agent)
        assert agent.agent_driver == "internal" and settle.await_count == 3 and len(calls) == 4
        attempts = await db.scalars(select(TaskAttempt).where(TaskAttempt.task_id == task.id).order_by(TaskAttempt.attempt_number))
        [original, reopened] = [item.data["agent_run"] for item in attempts if "agent_run" in item.data]
        assert original["task_admission"] == LEGACY_LOCAL_READ_TASK_ADMISSION
        assert original["configured_driver_code"] == "internal" and len(original[LEGACY_TASK_SKILL_TRACE_KEY]) == 64
        assert {**original, "attempt_id": reopened["attempt_id"]} == reopened
        persisted = (await db.scalars(select(LLMCall).where(LLMCall.task_id == task.id))).all()
        assert len(persisted) == 4 and all(str(call.task_attempt_id) == original["attempt_id"] for call in persisted)
        if revoke:
            assert task.status is TaskStatus.ERROR
            assert answer not in (task.execution_result or {}).get("result", "")
        else:
            result = task.get_execution_result()
            assert task.status is TaskStatus.SUCCESS and result is not None and result.result == answer
            assert result.metadata["driver_code"] == rust_driver.RUST_HARNESS.code and result.usage.requests == 4
    finally:
        await runner.cleanup()
