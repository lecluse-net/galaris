"""A saved hosted PLAN synthesis must use one admitted provider call."""

import asyncio
from importlib.util import find_spec
from uuid import uuid4

import pytest
from aiohttp import web
from sqlalchemy import select

from app.agent import Agent, Title
from app.agent.planner_contracts import register_planner_output_contracts
from app.llm import LLM, LLMProvider, inference_execution, inference_lifecycle, model_usages
from app.llm.contracts import StructuredInferenceRequest
from app.llm.facade import control_inference, inference_output_spec, read_inference, stream_inference
from app.llm.inference_compatibility import worker_execution_request
from app.llm.models import LLMCall, LLMProviderPermit
from app.llm.profile_models import LlmProfile
from app.llm.subscription_policy import LLMExecutionAuthority
from app.task import Task, TaskStatus, scheduler
from app.task.models import TaskAttempt
from core import settings
from core.user import UserModel
from core.util import get_encryption_service
from tests.conftest import responses_sse  # noqa: F401


MODEL = "deepseek/deepseek-v4.1-flash-1017"
KEY = "synthetic-openrouter-plan-key"
PROMPT = "Language: English\n\nObjective:\nSummarize the two fictional counts.\n\nStep results:\nA had 3. B had 5."
INSTRUCTIONS = "Synthesize the overall result using only the supplied synthetic step results."
ANSWER = "<p>The verified fictional total is eight.</p>"


@pytest.mark.asyncio
@pytest.mark.parametrize(("effort", "outcome"), [(None, "complete"), ("none", "complete"), ("high", "complete"), ("high", "truncated")])
async def test_saved_openrouter_plan_synthesis_retains_its_physical_receipt(
    inference_db, monkeypatch, unused_tcp_port, responses_sse, effort, outcome,
):
    db = inference_db
    monkeypatch.setattr(settings, "APP_ENV", "prod")
    provider = (await db.scalars(select(LLMProvider).where(LLMProvider.catalog_code == "openrouter"))).one()
    model = (await db.scalars(select(LLM).where(LLM.llm_name == MODEL, LLM.llm_provider_id == provider.id))).one()
    provider.base_url = f"http://127.0.0.1:{unused_tcp_port}/api/v1"
    provider.api_key = get_encryption_service().encrypt(KEY)
    provider.is_active = True
    suffix = uuid4().hex
    user = UserModel(email=f"historical-plan-{suffix}@example.test", hashed_password="unused")
    title = Title(label=f"Synthetic planner {suffix}", gender="X")
    profile = LlmProfile(label=f"Synthetic OpenRouter PLAN {suffix}", text_high_llm_id=model.id,
                         text_high_reasoning_effort=effort, text_standard_llm_id=model.id,
                         text_standard_reasoning_effort=effort)
    db.add_all([user, title, profile])
    await db.flush()
    agent = Agent(code=suffix, user_id=user.id, title_id=title.id, first_name="Synthetic", last_name="Planner",
                  profile_id=profile.id)
    db.add(agent)
    await db.flush()
    task = Task(label="Synthetic PLAN awaiting synthesis", objective="Summarize the synthetic counts.",
                status=TaskStatus.PLAN, agent_id=agent.id, requester_user_id=user.id)
    db.add(task)
    await db.commit()
    claim = await scheduler._claim_specific(task.id, priority=0)
    assert claim is not None and claim[1] == TaskStatus.PLAN
    task_attempt_id = await db.scalar(select(TaskAttempt.id).where(
        TaskAttempt.task_id == task.id, TaskAttempt.lease_token == claim[-1],
    ))
    assert task_attempt_id is not None

    register_planner_output_contracts()
    request = StructuredInferenceRequest(
        llm_id=model.id, task_id=task.id, agent_id=agent.id, purpose="agent.synthesis",
        model_field=model_usages.PLANNER, reasoning_effort=effort, parameters={"temperature": 0.2},
        prompt=PROMPT, system_prompt=INSTRUCTIONS, request_limit=2, profile_fallback_resolved=True,
        rust_planner=True, rust_transport_llm_ids=(model.id,),
        output=inference_output_spec("galaris.planner.synthesis/v1", mode="text"),
    )
    # This is the saved admission shape of the older hosted planner, before
    # either of the flags for a native wire existed. The rest uses real commands.
    key = await inference_lifecycle.create(
        request, inference_id=None, authority=LLMExecutionAuthority(requester_user_id=user.id), prepared=True,
    )
    saved = await read_inference(key)
    assert saved.status == "prepared" and saved.request == request
    received = []
    opened = asyncio.Event()
    release = asyncio.Event()

    async def generation(incoming):
        body = await incoming.json()
        received.append((incoming.path, incoming.headers["Authorization"], body))
        terminal = {
            "id": "synthetic-plan-synthesis-response", "object": "response", "model": MODEL, "status": "completed",
            "output": [{
                "id": "synthetic-plan-synthesis-output", "type": "message", "role": "assistant", "status": "completed",
                "content": [{"type": "output_text", "annotations": [], "text": ANSWER}],
            }],
            "usage": {"input_tokens": 15, "output_tokens": 5, "total_tokens": 20, "cost": .000031},
        }
        wire = responses_sse(terminal)
        response = web.StreamResponse(headers={"Content-Type": "text/event-stream"})
        await response.prepare(incoming)
        early, sep, remainder = wire.partition("\n\n")
        await response.write((early + sep).encode())
        opened.set()
        await release.wait()
        if outcome != "truncated":
            await response.write(remainder.encode())
        else:
            # A real output fragment arrived, but not the terminal receipt.
            await response.write((remainder.rsplit("\n\n", 2)[0] + "\n\n").encode())
        await response.write_eof()
        return response

    async def events():
        return [event async for event in stream_inference(key)]

    server = web.Application()
    server.router.add_post("/api/v1/responses", generation)
    runner = web.AppRunner(server, handler_cancellation=True)
    await runner.setup()
    terminal = waiting = None
    command = uuid4()
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        async with asyncio.timeout(30):
            started = await control_inference(key, "start", command_id=command)
            terminal = asyncio.create_task(events())
            waiting = asyncio.create_task(opened.wait())
            await asyncio.wait({terminal, waiting}, return_when=asyncio.FIRST_COMPLETED)
            if not opened.is_set():
                failure = (await read_inference(key)).attempts[-1].result
                pytest.fail(str(failure.metadata if failure is not None else failure))
            live = await read_inference(key)
            [running] = live.attempts
            assert running.status == "running"
            [call_id] = running.call_ids
            assert await worker_execution_request(live, running.id) == request
            assert await inference_lifecycle.claim(key) is None
            release.set()
            emitted = await terminal
            stored = await read_inference(key)
            assert await control_inference(key, "start", command_id=command) == started
            assert await read_inference(key) == stored
    finally:
        release.set()
        for background in (terminal, waiting):
            if background is not None and not background.done():
                background.cancel()
                await asyncio.gather(background, return_exceptions=True)
        await inference_execution.stop()
        await runner.cleanup()

    assert stored.request == request
    [attempt] = stored.attempts
    assert attempt.id == running.id and attempt.call_ids == [call_id]
    assert attempt.result is not None and emitted[-1].result == attempt.result
    assert sum(event.kind == "result" for event in emitted) == 1
    assert await inference_lifecycle.claim(key) is None
    [call] = (await db.scalars(select(LLMCall).where(LLMCall.inference_attempt_id == attempt.id))).all()
    assert await db.get(LLMProviderPermit, call.id) is None
    assert (call.id, call.task_id, call.task_attempt_id, call.agent_id, call.user_id, call.reasoning_effort) == (
        call_id, task.id, task_attempt_id, agent.id, user.id, effort,
    )
    [upstream] = received
    path, token, body = upstream
    assert (path, token) == ("/api/v1/responses", f"Bearer {KEY}")
    expected_body = {
        "input": [{"content": INSTRUCTIONS, "role": "system"}, {"content": PROMPT, "role": "user"}],
        "model": MODEL, "store": False, "stream": True, "temperature": .2,
    }
    if effort is not None:
        expected_body["reasoning"] = {"effort": effort}
    assert body == expected_body
    if outcome == "truncated":
        assert stored.status == "failed" and not attempt.result.success
        assert attempt.result.structured_output is None and call.status != "completed"
    else:
        assert stored.status == "completed" and attempt.result.success
        assert attempt.result.structured_output == ANSWER
        assert (call.input_tokens, call.output_tokens, call.total_tokens) == (15, 5, 20)
        assert call.upstream_request_id == "synthetic-plan-synthesis-response"
        assert attempt.result.cost == stored.cost == pytest.approx(call.cost)
        assert call.inference_cost == pytest.approx(.000031)
        if "sdk_messages" in attempt.result.metadata:
            # The same fixture can serve as oracle on the unmodified snapshot,
            # but a production qualification without the SDK must use Rust.
            assert find_spec("pydantic_ai") is not None
        else:
            assert attempt.result.metadata["provider_exchange"] == "rust"
