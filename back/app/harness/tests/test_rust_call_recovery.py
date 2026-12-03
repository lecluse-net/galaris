"""Take the SDK-free Task path through a real stop and a fresh provider slot."""

import asyncio
import json
from contextlib import aclosing
from datetime import datetime, timedelta, timezone
from unittest.mock import AsyncMock
from uuid import uuid4

import pytest
from aiohttp import web
from sqlalchemy import select

from app.agent import executor_service, facade, registry
from app.agent.contracts import AgentRunContext, ResolvedModel
from app.agent.execution_errors import HarnessExecutionError
from app.agent.models import Agent, Title
from app.connection import Connection
from app.connection.facade import set_connection_function_state
from app.document.models import Document
from app.harness import rust_driver, rust_task_loop
from app.harness.mcp_toolset import ExecutionEvidenceClient
from app.llm import LlmProfile
from app.llm.models import LLMCall
from app.llm.provider_models import LLM, LLMProvider
from app.services import ServiceModel, sync_integrated_service_connections
from app.services.models import TaskMcpReceipt
from app.skill import skill_service
from app.task.call_recovery import TaskCallRecoveryCommand, deliver_recovery, request_recovery
from app.task import scheduler
from app.task.models import Task, TaskAttempt, TaskStatus
from core.database import get_db_session
from core.params import runtime_settings
from core.user import UserModel
from core.util import get_encryption_service
from tests import conftest as inference_fixtures


chat_completions_sse = inference_fixtures.chat_completions_sse
responses_sse = inference_fixtures.responses_sse


@pytest.mark.asyncio
@pytest.mark.parametrize("provider_code, request_limit, worker_loss, before_headers", [
    ("deepseek", 3, False, False), ("openai-api", 3, False, False), ("openai-api", 2, False, False),
    ("openai-api", 3, True, False), ("deepseek", 3, False, True), ("openai-api", 4, True, False),
])
async def test_manual_recovery_closes_native_generation_without_repeating_tool(
    inference_db, monkeypatch, unused_tcp_port, chat_completions_sse, responses_sse,
    provider_code, request_limit, worker_loss, before_headers,
):
    chat = provider_code == "deepseek"
    exhausted = request_limit == 2
    fallback_model = request_limit == 4
    stalled_index = 2 if fallback_model else 1
    db = inference_db
    spec = rust_driver.RUST_HARNESS
    assert spec.supports_call_recovery
    monkeypatch.setitem(registry._DRIVER_SPECS, spec.code, spec)
    monkeypatch.setattr(runtime_settings, "TASK_AGENT_MAX_REQUESTS", request_limit)
    monkeypatch.setattr(facade, "_build_task_run_context", AsyncMock(return_value=AgentRunContext()))
    monkeypatch.setattr(executor_service, "executor_instructions", AsyncMock(return_value=""))
    fallback = AsyncMock(side_effect=AssertionError("The Task must keep its native provider loop."))
    monkeypatch.setattr(rust_driver, "run_rust_task_text", fallback)
    monkeypatch.setattr(rust_driver, "run_text_inference", fallback)

    provider = await db.scalar(select(LLMProvider).where(LLMProvider.catalog_code == provider_code))
    if provider is None:
        provider = LLMProvider(name="Synthetic recovery provider", catalog_code=provider_code)
        db.add(provider)
    provider.base_url = f"http://127.0.0.1:{unused_tcp_port}/v1"
    provider.api_key = get_encryption_service().encrypt("synthetic-key")
    provider.is_active = True
    llm = LLM(
        provider=provider, code=f"recover-{uuid4().hex}", llm_name="deepseek-chat" if chat else "gpt-5.4",
        label="Synthetic recovery model", cost_per_input_token=1, cost_per_output_token=2,
    )
    owner = UserModel(email="rust-recover@example.test", hashed_password="unused")
    db.add_all([owner, llm])
    await db.flush()
    agent = Agent(
        code=f"rust-recover-{uuid4().hex}", first_name="Synthetic", last_name="Agent",
        title=Title(label="Synthetic", gender="F"), user_id=owner.id, agent_driver=spec.code,
    )
    db.add(agent)
    await db.flush()
    if fallback_model:
        secondary = LLM(
            provider=provider, code=f"recover-secondary-{uuid4().hex}", llm_name="gpt-5.4-mini",
            label="Synthetic secondary model", cost_per_input_token=1, cost_per_output_token=2,
        )
        db.add(secondary)
        await db.flush()
        primary_profile = LlmProfile(label="Synthetic primary", text_standard_llm_id=llm.id)
        fallback_profile = LlmProfile(label="Synthetic fallback", text_standard_llm_id=secondary.id)
        db.add_all([primary_profile, fallback_profile])
        await db.flush()
        agent.profile_id, agent.fallback_profile_id = primary_profile.id, fallback_profile.id
    skill = await skill_service.get_by_code("galaris")
    await skill_service.set_agent_authorization(skill.id, agent.id, "disabled")
    await sync_integrated_service_connections(agent.id)
    connection = await db.scalar(select(Connection).join(ServiceModel).where(
        Connection.agent_id == agent.id, ServiceModel.code == "file_sharing",
    ))
    assert connection is not None
    await set_connection_function_state(connection.id, "file_create", "enabled", commit=False)
    title = f"Synthetic specimen {uuid4().hex[:6]}"
    lease = uuid4()
    task = Task(
        label=title, objective=f"<p>Create a text document called {title}.</p>",
        status=TaskStatus.EXEC, agent=agent, effort="standard", data={"plan_tools": ["file_create"]},
        requester_user_id=owner.id,
        lease_token=lease, attempt_count=1, lease_expires_at=datetime.now(timezone.utc) + timedelta(minutes=5),
    )
    db.add(task)
    await db.flush()
    db.add(TaskAttempt(task_id=task.id, attempt_number=1, phase="EXEC", status="CLAIMED",
                       worker_id="synthetic", data={}, lease_token=lease))
    await db.commit()
    monkeypatch.setattr(facade, "resolve_execution_model", AsyncMock(return_value=ResolvedModel(
        id=llm.id, code=llm.code, model_name=llm.llm_name, label=llm.label, requested_effort="standard",
    )))
    request = await facade.build_run_request(task)
    bodies = []
    dispatches = []
    call_tool = ExecutionEvidenceClient.call_tool

    async def observe_tool(self, name, arguments=None, **options):
        assert not await facade.request_call_recovery(request.driver_code, request.run_id)
        dispatches.append(name)
        return await call_tool(self, name, arguments, **options)

    monkeypatch.setattr(ExecutionEvidenceClient, "call_tool", observe_tool)
    provider_closed = asyncio.Event()
    partial_seen = asyncio.Event()
    partial = "Unconfirmed partial sentence"
    answer = "The synthetic specimen was created."
    if worker_loss:
        read_recovered_call = rust_task_loop.read_recovered_call

        async def lose_worker_after_stop(*args, **kwargs):
            recovered = await read_recovered_call(*args, **kwargs)
            assert recovered is not None
            monkeypatch.setattr(rust_task_loop, "read_recovered_call", read_recovered_call)
            raise RuntimeError("Synthetic worker loss after confirmed provider stop")

        monkeypatch.setattr(rust_task_loop, "read_recovered_call", lose_worker_after_stop)

    async def stream_provider(incoming):
        body = await incoming.json()
        assert incoming.headers.get("Authorization") == "Bearer synthetic-key"
        index = len(bodies)
        bodies.append(body)
        if fallback_model:
            assert body["model"] == ("gpt-5.4" if index < stalled_index else "gpt-5.4-mini")
        key = "messages" if chat else "input"
        if index:
            receipts = [
                item for item in body[key]
                if item.get("role") == "tool" or item.get("type") == "function_call_output"
            ]
            assert len(receipts) == 1 and "document://" in str(receipts[0])
        if fallback_model and index == 1:
            return web.json_response({"error": {"message": "Synthetic provider rate limit", "type": "rate_limit_error"}},
                                     status=429)
        if index > stalled_index:
            assert provider_closed.is_set()
            assert "current model call was interrupted" in str(body[key])
            assert partial not in str(body[key])
        text = partial if index == stalled_index else answer
        args = json.dumps({"path": "document://", "name": title, "content": "<p>Synthetic finding.</p>"})
        if chat:
            wire = chat_completions_sse(
                body["model"], text=text, tool=("file_create", "recorded-write", args) if index == 0 else None,
                terminal=index != stalled_index,
            )
        else:
            item = (
                {"id": "tool-0", "type": "function_call", "status": "completed", "call_id": "recorded-write",
                 "name": "file_create", "arguments": args}
                if index == 0 else
                {"id": "answer", "type": "message", "role": "assistant", "status": "completed",
                 "content": [{"type": "output_text", "annotations": [], "text": text}]}
            )
            wire = responses_sse({
                "id": f"response-{index}", "object": "response", "created_at": 1,
                "status": "completed", "model": body["model"], "output": [item],
                "usage": {"input_tokens": 12, "output_tokens": 3, "total_tokens": 15},
            }, empty_terminal=True)
            if index == stalled_index:
                wire = wire.strip().split("\n\n")
                wire = "\n\n".join(wire[:4]) + "\n\n"
        if index == stalled_index:
            try:
                if before_headers:
                    partial_seen.set()
                else:
                    response = web.StreamResponse(headers={"Content-Type": "text/event-stream"})
                    await response.prepare(incoming)
                    await response.write(wire.encode())
                await asyncio.Future()
            finally:
                provider_closed.set()
        return web.Response(text=wire, content_type="text/event-stream")

    traces = []

    async def consume():
        async with aclosing(facade.stream(request)) as events:
            async for event in events:
                traces.append(event)
                if event.message and partial in event.message.content:
                    partial_seen.set()
                if event.result is not None:
                    return event.result

    server = web.Application()
    server.router.add_post("/v1/chat/completions" if chat else "/v1/responses", stream_provider)
    runner = web.AppRunner(server, handler_cancellation=True)
    await runner.setup()
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        async with asyncio.timeout(30):
            consumer = asyncio.create_task(consume())
            try:
                await partial_seen.wait()
                assert not await facade.request_call_recovery(request.driver_code, uuid4())
                command = TaskCallRecoveryCommand(run_id=request.run_id, request_id=uuid4(), expected_control_version=0)
                async with get_db_session():
                    assert (await request_recovery(task.id, command)).state == "requested"
                    await deliver_recovery(task.id, uuid4())
                    await deliver_recovery(task.id, lease)
                async with get_db_session():
                    assert (await request_recovery(task.id, command)).state == "accepted"
                await provider_closed.wait()
                if worker_loss:
                    with pytest.raises(HarnessExecutionError, match="Synthetic worker loss"):
                        await consumer
                    await db.refresh(task)
                    task.lease_expires_at = datetime.now(timezone.utc) - timedelta(seconds=1)
                    await db.commit()
                    monkeypatch.setattr(scheduler, "_last_lease_recovery", 0.0)
                    await scheduler._recover_expired_leases()
                    await db.refresh(task)
                    assert task.status == TaskStatus.DISPATCH
                    task.next_attempt_at = None
                    await db.commit()
                    # A new worker sees a smaller global allowance, but the
                    # admitted logical run still owns its original third slot.
                    monkeypatch.setattr(runtime_settings, "TASK_AGENT_MAX_REQUESTS", request_limit - 1)
                    claim = await scheduler._claim_specific(task.id, priority=0)
                    assert claim is not None
                    await scheduler._run_claimed_action(claim[0], claim[1], claim[-1])
                    await db.refresh(task)
                    result = task.get_execution_result()
                    assert result is not None and result.success
                    assert result.result == answer and partial not in str(result.messages)
                    assert result.usage.requests == request_limit and result.usage.tool_calls == 1
                elif exhausted:
                    with pytest.raises(HarnessExecutionError):
                        await consumer
                else:
                    result = await consumer
                    assert result is not None and result.success
                    assert result.result == answer and partial not in str(result.messages)
                    assert result.usage.requests == 3 and result.usage.tool_calls == 1
                    assert [event.message.tool_name for event in traces if event.message].count("call_recovery") == 1
                    assert any(event.message.stream_mode == "snapshot" and not event.message.content
                               for event in traces if event.message) is not before_headers
            finally:
                consumer.cancel()
                await asyncio.gather(consumer, return_exceptions=True)
    finally:
        await runner.cleanup()

    [receipt] = (await db.scalars(select(TaskMcpReceipt).where(TaskMcpReceipt.task_id == task.id))).all()
    assert receipt.acknowledged and receipt.tool_name == "file_create"
    assert dispatches == ["file_create"]
    [created] = (await db.scalars(select(Document).where(Document.title == title))).all()
    assert created.content == "<p>Synthetic finding.</p>"
    ledger = (await db.scalars(select(LLMCall).where(LLMCall.task_id == task.id).order_by(LLMCall.started_at))).all()
    assert len(bodies) == len(ledger) == request_limit
    assert ledger[0].status == "completed" and ledger[stalled_index].status == "cancelled"
    if fallback_model:
        assert ledger[1].status == "error"
    if not exhausted:
        assert ledger[-1].status == "completed"
    assert {row.agent_run_id for row in ledger} == {request.run_id}
    if worker_loss:
        assert ledger[-1].task_attempt_id != ledger[0].task_attempt_id
    if not exhausted:
        assert result.metadata["llm_call_ids"] == [str(call.id) for call in ledger]
    fallback.assert_not_awaited()
