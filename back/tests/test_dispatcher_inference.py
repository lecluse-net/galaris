import asyncio
import builtins
import json
from contextlib import aclosing
from datetime import datetime, timedelta, timezone
from importlib.util import find_spec, resolve_name
from types import SimpleNamespace
from uuid import uuid4

import pytest
from sqlalchemy import select

from app.agent.dispatcher import Dispatcher
from app.connection import Connection
from app.conversation import ConversationRound, ConversationTaskLink
from app.llm.facade import (
    llm_call_accounting,
    read_inference,
    stream_inference,
    start_inference,
    control_inference,
)
from app.llm.models import LLMCall, LLMInference
from app.messenger import Room
from app.task.models import Task, TaskAttempt, TaskStatus
from tests import test_inference_lifecycle as lifecycle
from tests.test_conversation_concurrency import seed_round
from tests.test_text_inference import request_for

runtime = lifecycle.runtime


@pytest.mark.asyncio
async def test_single_choice_task_persists_dispatch_without_inference(runtime, monkeypatch):
    from dataclasses import replace
    from unittest.mock import AsyncMock
    from app.agent import dispatcher as dispatcher_module, dispatcher_service
    from app.agent.contracts import DriverPipelinePolicy
    from app.agent.registry import INTERNAL_HARNESS
    from app.task import task_service

    db, _llm, requests, _mode = runtime
    _context, _options, task_id, _attempt = await dispatch_context(db, "task")
    task = await task_service.get_by_id(task_id)
    task.objective = "Écris à Nina, nina@example.org."
    spec = replace(INTERNAL_HARNESS, pipeline_policy=DriverPipelinePolicy(
        use_planner=False, execution_efforts=frozenset({"standard", "high"}),
        uses_llm_calls=False,
    ))
    monkeypatch.setattr(Dispatcher, "_task_executor_driver", staticmethod(lambda task: spec))
    model_check = AsyncMock(side_effect=AssertionError("No choice to infer"))
    monkeypatch.setattr(dispatcher_module, "has_agent_profile_model", model_check)

    result = await dispatcher_service.run(task)

    await db.refresh(task)
    assert task.get_dispatch_result() == result
    assert [item.normalized_value for item in task.get_dispatch_result().contact_infos] == ["nina@example.org"]
    assert task.status == TaskStatus.DISPATCH
    assert task.effort == "standard"
    assert requests == []
    assert await db.scalar(select(LLMInference.id)) is None
    assert await db.scalar(select(LLMCall.id)) is None
    model_check.assert_not_awaited()


async def dispatch_context(db, kind):
    round_id = await seed_round()
    agent_id = await db.scalar(
        select(Connection.agent_id)
        .join(Room, Room.connection_id == Connection.id)
        .join(ConversationRound, ConversationRound.room_id == Room.id)
        .where(ConversationRound.id == round_id)
    )
    task_id, attempt_id = None, None
    if kind == "task":
        token = uuid4()
        task = Task(
            label="Dispatcher",
            objective="Répondre à Alice.",
            agent_id=agent_id,
            status=TaskStatus.DISPATCH,
            lease_token=token,
            lease_expires_at=datetime.now(timezone.utc) + timedelta(minutes=5),
        )
        db.add(task)
        await db.flush()
        attempt = TaskAttempt(
            task_id=task.id, attempt_number=1, phase="DISPATCH", worker_id="test", lease_token=token
        )
        db.add_all(
            [attempt, ConversationTaskLink(round_id=round_id, task_id=task.id, action_key="test")]
        )
        await db.flush()
        task_id, attempt_id = task.id, attempt.id
        await db.commit()
    context = SimpleNamespace(
        id=task_id or round_id,
        agent_id=agent_id,
        data={"language": "fr"},
        reasoning_effort_override="low",
    )
    options = dict(
        record_task_trace=kind == "task",
        allow_end=kind == "ai",
        conversation_round_id=round_id,
        agent_run_id=uuid4(),
    )
    return context, options, task_id, attempt_id


@pytest.mark.asyncio
@pytest.mark.parametrize("language", ["fr", "en"])
@pytest.mark.parametrize("protocol", ["chat", "responses"])
@pytest.mark.parametrize("kind, scenario", [
    ("task", "valid"), ("task", "malformed"), ("task", "partial_then_valid"),
    ("task", "missing_optional"), ("ai", "valid"), ("ai", "malformed"),
    ("ai", "partial_then_valid"), ("ai", "missing_optional"), ("human", "valid"),
])
async def test_production_dispatch_preserves_protocol_fallback_and_durable_lineage(
    runtime, kind, scenario, protocol, language
):
    db, llm, requests, mode = runtime
    context, options, task_id, attempt_id = await dispatch_context(db, kind)
    context.data["language"] = language
    if protocol == "responses":
        llm.provider.base_url = "https://api.openai.com/v1"
        await db.commit()
    if kind == "human":
        with llm_call_accounting() as accounting:
            result = await Dispatcher().run_conversation(
                round_id=options["conversation_round_id"],
                run_id=options["agent_run_id"],
                agent_id=context.agent_id,
                language=language,
                objective="Répondre à Alice.",
                sender_is_ai=False,
            )
        assert result.success is True
        assert result.decision.route == "EXEC"
        assert result.decision.effort == "standard"
        assert result.decision.language == language
        assert result.cost == accounting.cost == 0
        assert requests == []
        assert await db.scalar(select(LLMInference.id)) is None
        assert await db.scalar(select(LLMCall.id)) is None
        return
    route = "END" if kind == "ai" else "EXEC"
    effort = "high" if kind == "task" else "standard"
    complete = {"route": route, "effort": effort, "language": language.upper()}
    if kind == "task":
        complete["organization"] = "tracked"
    outputs = [json.dumps(complete)]
    if scenario == "malformed":
        outputs = ["invalid JSON"] * 3
    elif scenario == "partial_then_valid":
        # The earlier output remains in the journal, with deliberately different
        # language/effort. Only the SDK-validated output may drive the dispatcher.
        outputs.insert(0, json.dumps({"language": "en" if language == "fr" else "fr"}))
    elif scenario == "missing_optional":
        outputs = [json.dumps({"route": route})]
    failed = scenario == "malformed" or (kind == "ai" and scenario == "partial_then_valid")
    expected_effort = "standard" if failed or scenario == "missing_optional" else effort
    expected_language = "en" if scenario == "missing_optional" else language
    mode.update(structured=True, outputs=outputs)
    with llm_call_accounting() as accounting:
        result = await Dispatcher()._infer_dispatch(
            context, 0.0, "Return a route.", "Répondre à Alice.", llm_override=llm, **options
        )
    assert result.success is True  # The advisory gate keeps its existing fallback contract.
    assert result.decision.route == route
    assert result.decision.effort == expected_effort
    assert result.decision.language == expected_language
    assert bool(result.decision.reasoning) == failed
    request_count = 2 if kind == "task" and scenario in {"malformed", "partial_then_valid"} else 1
    assert len(requests) == request_count
    assert all(request["stream"] is True for request in requests)
    assert all(bool(request.get("tools")) == (kind == "task") for request in requests)
    key = await db.scalar(select(LLMInference.id))
    snapshot = await read_inference(key)
    assert snapshot.status == ("failed" if failed else "completed")
    assert snapshot.request.task_id == task_id
    assert snapshot.request.agent_id == context.agent_id
    assert snapshot.request.agent_run_id == options["agent_run_id"]
    assert snapshot.request.conversation_round_id == options["conversation_round_id"]
    assert snapshot.request.reasoning_effort == "low"
    assert snapshot.request.parameters == {"temperature": 0.0, "max_tokens": 256}
    assert snapshot.request.output.mode == ("tool" if kind == "task" else "prompted")
    assert snapshot.request.output_retries == (None if kind == "task" else 0)
    calls = list(await db.scalars(select(LLMCall)))
    assert accounting.cost == snapshot.cost == pytest.approx(sum(call.cost for call in calls))
    if not failed:
        assert result.cost == accounting.cost
    for call in calls:
        assert call.task_id == task_id
        assert call.task_attempt_id == attempt_id
        assert call.agent_id == context.agent_id
        assert call.agent_run_id == options["agent_run_id"]
        assert call.conversation_round_id == options["conversation_round_id"]
        assert call.inference_attempt_id == snapshot.attempts[0].id
    events = [event async for event in stream_inference(key)]
    assert sum(event.kind == "result" for event in events) == 1
    terminal = events[-1].result
    assert terminal.success is not failed
    assert (terminal.structured_output is None) == failed
    if not failed:
        expected_output = {"route": route, "effort": expected_effort, "language": expected_language}
        if kind == "task":
            expected_output.update({
                "organization": "direct" if scenario == "missing_optional" else "tracked",
                "clarification_questions": [],
            })
            assert result.decision.organization == expected_output["organization"]
        assert terminal.structured_output == expected_output
        assert json.loads(terminal.result) == expected_output
    if kind == "task" and scenario == "partial_then_valid":
        tools = [message for message in terminal.messages if message.tool_call_external_id]
        assert [message.tool_arguments for message in tools] == [json.loads(output) for output in outputs]
    assert (await read_inference(key)).attempts[-1].result == terminal
    assert len(requests) == request_count  # Reading the decision never invokes the provider again.


@pytest.mark.asyncio
async def test_production_dispatch_keeps_forced_choices_above_inference(runtime):
    db, llm, _, mode = runtime
    context, options, _, _ = await dispatch_context(db, "task")
    mode.update(structured=True, outputs=['{"route":"PLAN","effort":"standard"}'])
    result = await Dispatcher()._infer_dispatch(
        context,
        0.0,
        "Return a route.",
        "Répondre.",
        llm_override=llm,
        force_route="EXEC",
        force_effort="high",
        **options,
    )
    assert result.decision.route == "EXEC"
    assert result.decision.effort == "high"
    key = await db.scalar(select(LLMInference.id))
    raw = (await read_inference(key)).attempts[0].result.structured_output
    assert raw["route"] == "PLAN" and raw["effort"] == "standard"


@pytest.mark.asyncio
@pytest.mark.parametrize("consumer", [
    "task_dispatch", "task_dispatch_legacy", "task_dispatch_chat_protocol", "task_dispatch_fallback",
    "conversation_dispatch", "conversation_invalid", "cancel_dispatch",
    "planner", "planner_materialized", "planner_limits", "planner_deepseek", "planner_fallback",
    "planner_protocol_fallback",
    "planner_recovery", "planner_synthesis", "planner_cancelled",
])
async def test_structured_agent_inference_uses_native_provider_transport(
    inference_db, monkeypatch, unused_tcp_port, responses_sse, consumer,
):
    import httpx
    import httpx2
    from aiohttp import web
    from unittest.mock import AsyncMock, Mock

    from app.agent import planner_service
    from app.agent.models import Agent
    from app.llm import LlmProfile, rust_structured_provider
    from app.llm.contracts import StructuredInferenceRequest
    from app.llm.provider_models import LLM, LLMProvider
    from app.llm.purposes import LLMCallPurpose
    from app.task import task_service
    from core import settings
    from core.util import get_encryption_service

    db = inference_db
    legacy = consumer == "task_dispatch_legacy"
    sdk_imports: list[str] = []
    if legacy:
        if find_spec("pydantic_ai") is None:
            pytest.skip("The hybrid provider exchange requires Pydantic AI.")
    else:
        # Refuse imports even when another test has already loaded the SDK or an adapter.
        # Record attempts so a caught ImportError cannot hide a fallback.
        import_module = builtins.__import__
        legacy_modules = {
            "app.llm.legacy_inference", "app.llm.legacy_protocol_decoder",
            "app.llm.legacy_provider_profile", "app.llm.pydantic_ai_utils",
        }

        def require_native_import(name, globals=None, locals=None, fromlist=(), level=0):
            package = globals.get("__package__") if globals else None
            module = resolve_name("." * level + name, package) if level and package else name
            for candidate in (module, *(f"{module}.{attribute}" for attribute in (fromlist or ()))):
                if candidate in legacy_modules or candidate == "pydantic_ai" or candidate.startswith("pydantic_ai."):
                    sdk_imports.append(candidate)
                    raise ImportError(f"Native Dispatcher and Planner must not import {candidate}.")
            return import_module(name, globals, locals, fromlist, level)

        monkeypatch.setattr(builtins, "__import__", require_native_import)

    cancellation = consumer in {"cancel_dispatch", "planner_cancelled"}
    invalid = consumer == "conversation_invalid"
    conversation = consumer in {"conversation_dispatch", "conversation_invalid", "cancel_dispatch"}
    planning = consumer.startswith("planner")
    recovery = consumer == "planner_recovery"
    synthesis = consumer == "planner_synthesis"
    fallback = consumer.endswith("_fallback")
    cross_protocol = consumer == "planner_protocol_fallback"
    fallback_index = 1 if cross_protocol else 0
    chat_protocol = consumer in {"task_dispatch_chat_protocol", "planner_deepseek"}
    forced = consumer == "task_dispatch"
    context, options, task_id, attempt_id = await dispatch_context(db, "ai" if conversation else "task")
    if forced:
        options.update(clamp_to=("EXEC",), force_route="EXEC", force_effort="high")
    task = await task_service.get_by_id(task_id) if task_id is not None else None
    provider_code = "deepseek" if chat_protocol else "openrouter"
    provider = await db.scalar(select(LLMProvider).where(LLMProvider.catalog_code == provider_code))
    if provider is None:
        provider = LLMProvider(name="Synthetic provider", catalog_code=provider_code)
        db.add(provider)
    provider.base_url = f"http://127.0.0.1:{unused_tcp_port}/v1"
    provider.api_key = get_encryption_service().encrypt("synthetic-key")
    provider.is_active = True
    llm = LLM(code=f"structured-rust-{uuid4()}", label="Synthetic text model",
              llm_name="deepseek-chat" if chat_protocol else "deepseek/deepseek-chat",
              provider=provider, cost_per_input_token=1, cost_per_output_token=2)
    db.add(llm)
    secondary = None
    if fallback:
        secondary_provider = provider
        if cross_protocol:
            secondary_provider = await db.scalar(select(LLMProvider).where(LLMProvider.catalog_code == "deepseek"))
            if secondary_provider is None:
                secondary_provider = LLMProvider(name="Synthetic Chat provider", catalog_code="deepseek")
                db.add(secondary_provider)
            secondary_provider.base_url = provider.base_url
            secondary_provider.api_key = provider.api_key
            secondary_provider.is_active = True
        secondary = LLM(code=f"structured-rust-secondary-{uuid4()}", label="Synthetic backup",
                        llm_name="deepseek-chat" if cross_protocol else "openai/gpt-4o-mini",
                        provider=secondary_provider, cost_per_input_token=1, cost_per_output_token=2)
        db.add(secondary)
        await db.flush()
        profile_field = "text_high_llm_id" if planning else "text_low_llm_id"
        primary_profile = LlmProfile(label="Rust inference primary", **{profile_field: llm.id})
        secondary_profile = LlmProfile(label="Rust inference fallback", **{profile_field: secondary.id})
        db.add_all([primary_profile, secondary_profile])
        await db.flush()
        agent = await db.get(Agent, context.agent_id)
        agent.profile_id, agent.fallback_profile_id = primary_profile.id, secondary_profile.id
    if planning:
        task.status = TaskStatus.PLAN
        attempt = await db.get(TaskAttempt, attempt_id)
        attempt.phase = "PLAN"
        monkeypatch.setattr(planner_service, "require_agent_profile_model_for_id", AsyncMock(return_value=llm))
    await db.commit()
    monkeypatch.setattr(settings, "APP_ENV", "dev")
    if chat_protocol or cross_protocol:
        # This synthetic connection exposes only Chat Completions.
        policy_for_model = rust_structured_provider.responses_policy_for_model
        monkeypatch.setattr(
            rust_structured_provider, "responses_policy_for_model",
            lambda candidate: None if candidate.provider.catalog_code == "deepseek" else policy_for_model(candidate),
        )
    sdk_model_factory = None
    if legacy:
        from app.llm import legacy_inference

        # Exercise the historical Rust output loop with SDK messages while keeping
        # the same admitted provider transport, validation and persisted result.
        monkeypatch.setattr(legacy_inference, "PydanticAgent",
                            Mock(side_effect=AssertionError("Rust must own the model output loop.")))
        monkeypatch.setattr(rust_structured_provider, "structured_wire_available", lambda *_args: False)
        monkeypatch.setattr(rust_structured_provider, "generic_output_available", lambda _request: False)
        sdk_model_factory = AsyncMock(wraps=legacy_inference.build_model_for_llm)
        monkeypatch.setattr(legacy_inference, "build_model_for_llm", sdk_model_factory)

    async def python_http(_transport, request):
        assert request.method == "GET", "The native transport must send the provider POST."
        return httpx.Response(200, json={"data": []})

    monkeypatch.setattr(httpx.AsyncHTTPTransport, "handle_async_request", python_http)
    monkeypatch.setattr(httpx2.AsyncHTTPTransport, "handle_async_request", python_http)

    step = {"label": "Check sample", "objective": "<p>Count the synthetic entries.</p>"}
    if synthesis:
        outputs = ["<p>The synthetic sample was checked.</p>"]
    elif recovery:
        outputs = [{"outcome": "REPLAN"}, {"outcome": "REPLAN", "steps": [step]}]
    elif planning:
        invalid_plan = {"steps": [{"label": "Check sample"}]}
        if consumer == "planner_limits":
            monkeypatch.setattr(planner_service.runtime_settings, "TASK_PLAN_MAX_LEAVES", 1)
            invalid_plan = {"steps": [step, {**step, "label": "Another leaf"}]}
        outputs = [invalid_plan, {
            "brief": {"objective": "<p>Verify the synthetic sample.</p>"},
            "steps": [step],
        }]
        if consumer == "planner_limits":
            outputs.insert(1, {"steps": [{
                **step, "collection": {
                    "inventory_objective": "Discover synthetic entries",
                    "inventory_tools": ["file_create"],
                    "item_objective": "Check one synthetic entry",
                },
            }]})
    elif conversation:
        outputs = [{"route": "PLAN" if invalid else "END", "language": "FR"}]
    else:
        outputs = [{"language": "en"}, {
            "route": "PLAN" if forced else "EXEC", "effort": "standard" if forced else "high", "language": "fr",
        }]
    requests = []
    started, disconnected = asyncio.Event(), asyncio.Event()

    async def respond(request):
        body = await request.json()
        index = len(requests)
        requests.append(body)
        is_chat = request.path.endswith("/chat/completions")
        assert request.headers.get("Authorization") == "Bearer synthetic-key"
        assert body["stream"] is True
        assert bool(body.get("tools")) is not (conversation or synthesis)
        if conversation:
            assert "Return a JSON object matching this schema" in json.dumps(body["input"])
        if fallback:
            if index == fallback_index:
                assert body["model"] == llm.llm_name
                return web.json_response({"error": {"message": "Synthetic provider authentication failure"}}, status=401)
            assert body["model"] == (llm.llm_name if index < fallback_index else secondary.llm_name)
        output = json.dumps(outputs[index - int(fallback and index > fallback_index)])
        if conversation or synthesis:
            output = (outputs[index] if synthesis else "\x60\x60\x60json\n" + output + "\n\x60\x60\x60")
            item = {"id": f"text-{index}", "type": "message", "role": "assistant", "status": "completed",
                    "content": [{"type": "output_text", "annotations": [], "text": output}]}
        else:
            tool = next(tool for tool in body["tools"] if tool["type"] == "function")
            if is_chat:
                call = {"index": 0, "id": f"call-{index}", "type": "function",
                        "function": {"name": tool["function"]["name"], "arguments": output[:4]}}
                chunks = [
                    {"choices": [{"index": 0, "delta": {"role": "assistant", "tool_calls": [call]}, "finish_reason": None}]},
                    {"choices": [{"index": 0, "delta": {"tool_calls": [
                        {"index": 0, "function": {"arguments": output[4:]}},
                    ]}, "finish_reason": None}]},
                    {"choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}],
                     "usage": {"prompt_tokens": 20, "completion_tokens": 5, "total_tokens": 25}},
                ]
                wire = "".join("data: " + json.dumps({
                    "id": f"response-{index}", "object": "chat.completion.chunk", "created": 1,
                    "model": body["model"], **chunk,
                }) + "\n\n" for chunk in chunks)
                return web.Response(text=wire + "data: [DONE]\n\n", content_type="text/event-stream")
            item = {"id": f"tool-{index}", "type": "function_call", "status": "completed",
                    "call_id": f"call-{index}", "name": tool["name"], "arguments": output}
        items = [item]
        if index == 0 and consumer in {"planner_limits", "planner_protocol_fallback"}:
            items.insert(0, {"type": "reasoning", "id": "reasoning-0", "status": "completed", "summary": [
                {"type": "summary_text", "text": "Inspect the synthetic inventory."},
            ]})
        stream = responses_sse({
            "id": f"response-{index}", "object": "response", "created_at": 1,
            "status": "completed", "model": body["model"], "output": items,
            "usage": {"input_tokens": 20, "output_tokens": 5, "total_tokens": 25},
        })
        if cancellation:
            response = web.StreamResponse(headers={"Content-Type": "text/event-stream"})
            await response.prepare(request)
            partial, _, _ = stream.rpartition("\n\ndata: ")
            await response.write((partial + "\n\n").encode())
            started.set()
            try:
                await asyncio.Future()
            finally:
                disconnected.set()
        return web.Response(text=stream, content_type="text/event-stream")

    async def dispatch_inference():
        return await Dispatcher()._infer_dispatch(
            context, 0.0, "Return a route.", "Répondre à Alice.", llm_override=llm, **options,
        )

    async def plan_inference():
        return await planner_service.generate_evaluation_plan(
            task, llm_override=llm, system_prompt_override="Return a plan for the synthetic sample.",
        )

    server = web.Application()
    if chat_protocol or cross_protocol:
        server.router.add_post("/v1/chat/completions", respond)
    if not chat_protocol:
        server.router.add_post("/v1/responses", respond)
    runner = web.AppRunner(server, handler_cancellation=True)
    await runner.setup()
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        async with asyncio.timeout(15):
            if cancellation:
                consumer_task = asyncio.create_task(plan_inference() if planning else dispatch_inference())
                try:
                    await started.wait()
                    key = await db.scalar(select(LLMInference.id))
                    async with aclosing(stream_inference(key)) as events:
                        first = await anext(events)
                        assert first.message is not None
                        consumer_task.cancel()
                        with pytest.raises(asyncio.CancelledError):
                            await consumer_task
                        tail = [event async for event in events]
                    await disconnected.wait()
                finally:
                    consumer_task.cancel()
                    await asyncio.gather(consumer_task, return_exceptions=True)
                assert len(requests) == 1
                assert tail[-1].kind == "result"
                assert tail[-1].result.structured_output is None and not tail[-1].result.success
                stopped = await read_inference(key)
                assert stopped.status == "stopped"
                assert stopped.request.rust_planner is planning and stopped.request.rust_dispatch is not planning
                assert stopped.request.rust_structured_wire
                assert not sdk_imports
                [call] = (await db.scalars(select(LLMCall).where(LLMCall.llm_id == llm.id))).all()
                assert call.status == "cancelled"
                if planning:
                    assert call.task_id == task_id and call.task_attempt_id == attempt_id
                else:
                    assert call.conversation_round_id == options["conversation_round_id"]
                return
            if synthesis:
                answer, cost = await planner_service._synthesize(task, "Synthetic sample checked.")
                assert answer == outputs[-1]
                assert requests[-1]["temperature"] == 0.2
            elif recovery:
                decision, cost, _version = await planner_service._build_blocked_recovery(
                    task, blocked=task, children=(), steps=[{"label": "Blocked sample"}], cursor=0,
                )
                assert decision.outcome == "REPLAN"
                assert [item.objective for item in decision.steps] == [step["objective"]]
            elif consumer == "planner_materialized":
                await planner_service.advance(task)
                assert task.plan["cursor"] == 0 and task.paused
                [child] = await task_service.get_children(task.id)
                assert step["objective"] in child.objective
                assert child.status == TaskStatus.DISPATCH and not child.paused
                cost = task.cost
            elif planning:
                plan, cost = await plan_inference()
                assert [step.objective for step in plan.steps] == ["<p>Count the synthetic entries.</p>"]
                assert plan.brief.objective == "<p>Verify the synthetic sample.</p>"
            else:
                dispatch = await dispatch_inference()
                assert dispatch.success and bool(dispatch.decision.reasoning) == invalid
                assert dispatch.decision.route == ("END" if conversation else "EXEC")
                assert dispatch.decision.effort == ("standard" if conversation else "high")
                assert dispatch.decision.language == "fr"
                cost = dispatch.cost
    finally:
        await runner.cleanup()

    llm_ids = (llm.id, secondary.id) if secondary is not None else (llm.id,)
    calls = list(await db.scalars(select(LLMCall).where(LLMCall.llm_id.in_(llm_ids)).order_by(LLMCall.started_at)))
    assert len(calls) == len(requests) == len(outputs) + int(fallback)
    if fallback:
        assert calls[fallback_index].llm_id == llm.id and calls[fallback_index].status == "error"
        assert all(call.llm_id == secondary.id and call.fallback_from_llm_id == llm.id
                   for call in calls[fallback_index + 1:])
    assert all(call.status == "completed" and call.total_tokens == 25 for index, call in enumerate(calls)
               if not fallback or index != fallback_index)
    purpose = {
        "planner_recovery": LLMCallPurpose.AGENT_PLANNING_RECOVERY,
        "planner_synthesis": LLMCallPurpose.AGENT_SYNTHESIS,
    }.get(consumer, LLMCallPurpose.AGENT_PLANNING if planning else LLMCallPurpose.AGENT_DISPATCH)
    assert {(call.task_id, call.task_attempt_id, call.purpose) for call in calls} == {(task_id, attempt_id, purpose)}
    if not invalid:
        assert cost == pytest.approx(sum(call.cost for call in calls))
    snapshots = [await read_inference(key) for key in await db.scalars(select(LLMInference.id))]
    assert all(snapshot.request.rust_structured_wire is not legacy for snapshot in snapshots)
    assert not sdk_imports
    if sdk_model_factory is not None:
        sdk_model_factory.assert_awaited_once()
    assert {attempt.id for snapshot in snapshots for attempt in snapshot.attempts} == {
        call.inference_attempt_id for call in calls
    }
    if planning:
        [snapshot] = snapshots
        assert snapshot.request.rust_planner and not snapshot.request.rust_dispatch
        assert snapshot.request.rust_transport_llm_ids == llm_ids
        assert snapshot.attempts[0].result.metadata["inference_backend"] == "rust_planner"
        assert snapshot.attempts[0].result.metadata["provider_exchange"] == "rust"
        assert snapshot.attempts[0].result.structured_output is not None
        if consumer == "planner_limits":
            assert "maximum number of leaves" in json.dumps(requests[-1]["input"])
            assert "Collection discovery requires file_create and file_read" in json.dumps(requests[-1]["input"])
            assert any(item.get("role") == "assistant" and "Inspect the synthetic inventory." in item["content"]
                       for item in requests[-1]["input"] if isinstance(item.get("content"), str))
        if recovery:
            assert "Choose REPLAN with recovery steps" in json.dumps(requests[-1]["input"])
    else:
        [snapshot] = snapshots
        assert isinstance(snapshot.request, StructuredInferenceRequest)
        assert snapshot.request.rust_transport_llm_ids == llm_ids and snapshot.request.rust_dispatch
        result = snapshot.attempts[0].result
        if invalid:
            assert snapshot.status == "failed" and result.structured_output is None
        else:
            assert result.metadata["inference_backend"] == "rust_dispatch"
            assert result.metadata.get("provider_exchange") == (None if legacy else "rust")
            if legacy:
                from app.llm.inference_reader import transcript

                messages = await transcript(snapshot.id, snapshot.attempts[-1].id)
                assert messages[-1]["parts"][0]["outcome"] == "success"
            assert result.structured_output["route"] == outputs[-1]["route"]
            if forced:
                assert result.structured_output["effort"] == "standard"
    if not (conversation or synthesis):
        if chat_protocol or cross_protocol:
            assert any(item.get("role") == "tool" and item["tool_call_id"] == "call-0"
                       for item in requests[-1]["messages"])
            if cross_protocol:
                assert "Inspect the synthetic inventory." not in json.dumps(requests[-1]["messages"])
        else:
            assert any(item.get("type") == "function_call_output" and item["call_id"] == f"call-{int(fallback)}"
                       for item in requests[-1]["input"])


@pytest.mark.asyncio
async def test_cancelling_conversation_dispatch_stops_inference_without_a_fallback(runtime):
    db, llm, requests, mode = runtime
    context, options, _, _ = await dispatch_context(db, "ai")
    mode.update(structured=True, outputs=['{"route":"EXEC"}'], gate=asyncio.Event())
    consumer = asyncio.create_task(
        Dispatcher()._infer_dispatch(
            context,
            0.0,
            "Return a route.",
            "Répondre.",
            llm_override=llm,
            **options,
        )
    )
    async with asyncio.timeout(10):
        while not (key := await db.scalar(select(LLMInference.id))):
            await asyncio.sleep(0.02)
        stream = stream_inference(key)
        first = await anext(stream)
        assert first.message.content == "Je réfléchis."
        consumer.cancel()
        with pytest.raises(asyncio.CancelledError):
            await consumer
        tail = [event async for event in stream]
    assert len(requests) == 1
    assert tail[-1].result.success is False
    snapshot = await read_inference(key)
    assert snapshot.status == "stopped"
    assert snapshot.attempts[0].result.messages[0].content == "Je réfléchis."
    assert snapshot.attempts[0].result.structured_output is None


@pytest.mark.asyncio
async def test_foreground_dispatch_is_not_blocked_by_four_waiting_lab_inferences(runtime):
    from app.llm import llm_provider_service
    from app.llm.provider_schemas import LLMProviderUpdate

    db, llm, requests, mode = runtime
    # Saturate four background places while keeping the two dialogue reserves.
    # Uncatalogued providers otherwise default to a single physical call.
    await llm_provider_service.update_provider(llm.llm_provider_id, LLMProviderUpdate(max_concurrent_calls=6))
    context, options, _, _ = await dispatch_context(db, "ai")
    mode.update(concurrent=True, gate=asyncio.Event())
    keys = []
    for _ in range(4):
        key = await start_inference(request_for(llm))
        keys.append(key)
        stream = stream_inference(key)
        await asyncio.wait_for(anext(stream), 10)
        await stream.aclose()
    consumer = asyncio.create_task(
        Dispatcher()._infer_dispatch(
            context,
            0.0,
            "Return a route.",
            "Répondre.",
            llm_override=llm,
            **options,
        )
    )
    try:
        async with asyncio.timeout(5):
            while len(requests) < 5:
                await asyncio.sleep(0.02)
    finally:
        consumer.cancel()
        with pytest.raises(asyncio.CancelledError):
            await consumer
        for key in keys:
            await control_inference(key, "stop")
