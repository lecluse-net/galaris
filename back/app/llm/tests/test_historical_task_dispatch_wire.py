"""Exercise the saved V5 Dispatcher contract across the SDK-to-wire boundary."""

import asyncio
import json
from uuid import uuid4

import pytest
from aiohttp import web
from sqlalchemy import select

from app.agent import Agent, Title
from app.agent.dispatcher import register_dispatcher_output_contracts
from app.llm import LLM, LLMProvider, inference_execution, inference_lifecycle, model_usages
from app.llm.contracts import StructuredInferenceRequest
from app.llm.facade import control_inference, inference_output_spec, read_inference, stream_inference
from app.llm.inference_compatibility import worker_execution_request
from app.llm.models import LLMCall
from app.llm.subscription_policy import LLMExecutionAuthority
from app.task import Task, TaskStatus, scheduler
from app.task.models import TaskAttempt
from core import settings
from core.user import UserModel
from core.util import get_encryption_service
from tests import conftest as inference_fixtures


chat_completions_sse = inference_fixtures.chat_completions_sse


@pytest.mark.asyncio
@pytest.mark.parametrize(("environment", "hybrid", "valid"), [
    ("dev", True, True), ("prod", True, True), ("prod", False, True), ("prod", False, False),
])
async def test_unsent_task_dispatch_keeps_its_claim_correction_and_cost(
    inference_db, monkeypatch, unused_tcp_port, chat_completions_sse, environment, hybrid, valid,
):
    db = inference_db
    monkeypatch.setattr(settings, "APP_ENV", environment)
    suffix = uuid4().hex
    provider = await db.scalar(select(LLMProvider).where(LLMProvider.catalog_code == "gemini"))
    if provider is None:
        provider = LLMProvider(name="Synthetic Gemini", catalog_code="gemini")
        db.add(provider)
    provider.provider_type = "openai_compatible"
    provider.base_url = f"http://127.0.0.1:{unused_tcp_port}/v1beta/openai"
    provider.api_key = get_encryption_service().encrypt("synthetic-key")
    provider.is_active = True
    model_name = "gemini-2.5-flash"
    await db.flush()
    model = await db.scalar(select(LLM).where(LLM.llm_provider_id == provider.id, LLM.llm_name == model_name))
    if model is None:
        model = LLM(provider=provider, code=f"historical-dispatch-{suffix}", llm_name=model_name, label="Synthetic model")
        db.add(model)
    model.cost_per_input_token = 1
    model.cost_per_output_token = 2
    user = UserModel(email=f"historical-dispatch-{suffix}@example.test", hashed_password="unused")
    title = Title(label=f"Synthetic {suffix}", gender="X")
    db.add_all([user, title])
    await db.flush()
    agent = Agent(code=suffix, user_id=user.id, title_id=title.id, first_name="Synthetic", last_name="Dispatcher")
    db.add(agent)
    await db.flush()
    task = Task(label="Synthetic Task awaiting dispatch", objective="Classify the synthetic request.",
                agent_id=agent.id, requester_user_id=user.id, status=TaskStatus.CREATE)
    db.add(task)
    await db.commit()
    claim = await scheduler._claim_specific(task.id, priority=0)
    assert claim is not None and claim[1] == TaskStatus.CREATE
    task_attempt_id = await db.scalar(select(TaskAttempt.id).where(
        TaskAttempt.task_id == task.id, TaskAttempt.lease_token == claim[-1],
    ))
    assert task_attempt_id is not None
    register_dispatcher_output_contracts()
    request = StructuredInferenceRequest(
        llm_id=model.id, task_id=task.id, agent_id=agent.id,
        purpose="agent.dispatch", model_field=model_usages.DISPATCHER, reasoning_effort="low",
        prompt=task.objective, system_prompt="Classify a synthetic Task.",
        parameters={"temperature": 0.0, "max_tokens": 256}, request_limit=3,
        profile_fallback_resolved=True, rust_dispatch=hybrid,
        rust_transport_llm_ids=(model.id,) if hybrid else (),
        output=inference_output_spec("galaris.dispatcher.active/v5", mode="tool"),
    )
    # Bypass today's admission only to recreate what the historical worker saved.
    key = await inference_lifecycle.create(
        request, inference_id=None, authority=LLMExecutionAuthority(requester_user_id=user.id), prepared=True,
    )
    saved = await read_inference(key)
    assert saved.status == "prepared" and saved.request == request

    first_invalid = {"route": "END", "effort": "standard", "language": "FR"}
    second = {"route": "EXEC" if valid else "END", "effort": "standard", "language": "FR"}
    requests = []
    provider_open = asyncio.Event()
    finish = asyncio.Event()

    async def generation(incoming):
        body = await incoming.json()
        index = len(requests)
        requests.append(body)
        assert incoming.headers["Authorization"] == "Bearer synthetic-key"
        assert body["stream"] is True and body["model"] == model_name and "input" not in body
        assert body["temperature"] == 0.0 and body["max_tokens"] == 256 and body["reasoning_effort"] == "low"
        [tool] = body["tools"]
        assert tool["function"]["name"] == "final_result"
        assert request.prompt in json.dumps(body["messages"])
        if index:
            assert index == 1
            [correction] = [message for message in body["messages"] if message.get("role") == "tool"]
            assert correction["tool_call_id"] == "dispatch-0"
            assert "route" in correction["content"].lower()
        arguments = first_invalid if index == 0 else second
        wire = chat_completions_sse(model_name, tool=("final_result", f"dispatch-{index}", json.dumps(arguments)))
        if index:
            return web.Response(text=wire, content_type="text/event-stream")
        response = web.StreamResponse(headers={"Content-Type": "text/event-stream"})
        await response.prepare(incoming)
        first_frame, separator, suffix = wire.partition("\n\n")
        await response.write((first_frame + separator).encode())
        provider_open.set()
        await finish.wait()
        await response.write(suffix.encode())
        return response

    async def events():
        return [event async for event in stream_inference(key)]

    server = web.Application()
    server.router.add_post("/v1beta/openai/chat/completions", generation)
    runner = web.AppRunner(server, handler_cancellation=True)
    await runner.setup()
    terminal = reached = None
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        async with asyncio.timeout(30):
            await control_inference(key, "start")
            terminal = asyncio.create_task(events())
            reached = asyncio.create_task(provider_open.wait())
            await asyncio.wait({terminal, reached}, return_when=asyncio.FIRST_COMPLETED)
            if not provider_open.is_set():
                failure = (await read_inference(key)).attempts[-1].result
                pytest.fail(str(failure.metadata if failure is not None else failure))
            live = await read_inference(key)
            [running] = live.attempts
            assert running.status == "running"
            [first_call] = running.call_ids
            assert await worker_execution_request(live, running.id) == request
            assert await inference_lifecycle.claim(key) is None
            finish.set()
            emitted = await terminal
    finally:
        finish.set()
        for background in (terminal, reached):
            if background is not None and not background.done():
                background.cancel()
                await asyncio.gather(background, return_exceptions=True)
        await inference_execution.stop()
        await runner.cleanup()

    snapshot = await read_inference(key)
    [attempt] = snapshot.attempts
    assert snapshot.request == request and attempt.id == running.id
    assert attempt.call_ids[0] == first_call and len(attempt.call_ids) == len(requests) == 2
    assert attempt.result is not None and emitted[-1].result == attempt.result
    assert sum(event.kind == "result" for event in emitted) == 1
    assert await inference_lifecycle.claim(key) is None
    calls = (await db.scalars(select(LLMCall).where(LLMCall.inference_attempt_id == attempt.id))).all()
    assert {call.id for call in calls} == set(attempt.call_ids)
    assert all(call.status == "completed" and call.cost > 0 for call in calls)
    assert all((call.task_id, call.task_attempt_id, call.agent_id, call.agent_run_id, call.user_id, call.reasoning_effort) == (
        task.id, task_attempt_id, agent.id, request.agent_run_id, user.id, "low",
    ) for call in calls)
    if valid:
        assert snapshot.status == "completed" and attempt.result.success
        assert attempt.result.structured_output == {**second, "language": "fr", "organization": "direct",
                                                    "clarification_questions": []}
        assert attempt.result.metadata["provider_exchange"] == "rust" and "sdk_messages" not in attempt.result.metadata
        assert attempt.result.metadata["wire_messages"][-1]["tool_output"][0] == "dispatch-1"
        assert (attempt.result.usage.input_tokens, attempt.result.usage.output_tokens, attempt.result.usage.requests) == (
            24, 6, 2,
        )
        assert attempt.result.cost == snapshot.cost == pytest.approx(sum(call.cost for call in calls))
    else:
        assert snapshot.status == "failed" and not attempt.result.success and attempt.result.structured_output is None
        assert "within the admitted limits" in attempt.result.metadata["error"]
