"""Exercise the packaged Rust binary along the Task admission and selection paths."""

import asyncio
import builtins
import json
from contextlib import aclosing
from dataclasses import replace
from datetime import datetime, timedelta, timezone
from unittest.mock import AsyncMock
from uuid import uuid4

import pytest
from aiohttp import web
from sqlalchemy import select

from app.agent import executor_service, facade, registry
from app.agent.contracts import AIResult, AgentRunContext, ResolvedModel
from app.agent.execution_errors import HarnessCheckpointError, HarnessExecutionError
from app.agent.models import Agent, Title
from app.connection import Connection
from app.connection.facade import set_connection_function_state
from app.harness import rust_driver
from app.harnesses import service as harnesses
from app.llm import proxy_service, rust_chat
from app.llm.facade import read_inference_events
from app.llm.models import LLMCall
from app.llm.provider_models import LLM, LLMProvider
from app.services import ServiceModel, sync_integrated_service_connections
from app.services.authorization_models import ActionAuthorization
from app.services.models import TaskMcpReceipt
from app.skill import skill_service
from app.task import scheduler
from app.task.models import Task, TaskAttempt, TaskStatus
from core.native_runtime import NATIVE_RUNTIME_BINARY, RuntimeFeature
from core.user import UserModel
from core.util import get_encryption_service


@pytest.mark.asyncio
@pytest.mark.parametrize(("provider_code", "scenario"), [
    (None, "text"), (None, "legacy_text"), ("deepseek", "text"), ("openrouter", "text"), ("deepseek", "length"),
    ("deepseek", "cut"), ("openrouter", "missing_done"), ("deepseek", "rejected"),
    ("openrouter", "late_text"), ("openrouter", "late_finish"), ("openrouter", "extra_after_done"),
    ("deepseek", "stream_error"),
    ("deepseek", "read"), ("openrouter", "read"), ("deepseek", "read_cut"),
    ("openrouter", "read_missing_done"), ("openrouter", "read_native_lost"), ("deepseek", "read_turn_lost"),
    ("openrouter", "initial_turn_lost"),
    ("deepseek", "cancel"), ("deepseek", "ask"), ("openrouter", "direct"),
    ("deepseek", "invalid_json"), ("openrouter", "wrong_task"), ("openrouter", "repeat"),
    ("deepseek", "resume"), ("openrouter", "resume_final"), ("deepseek", "resume_legacy_final"),
    ("deepseek", "resume_unknown"),
    ("openrouter", "resume_revoked"),
])
async def test_select_and_run_text_harness_then_return_to_python(
    inference_db, monkeypatch, unused_tcp_port, provider_code, scenario,
):
    db = inference_db
    rust_harness = rust_driver.RUST_HARNESS
    assert rust_driver.RUNTIME_BINARY == NATIVE_RUNTIME_BINARY
    assert rust_driver.RUNTIME_BINARY.is_file()
    monkeypatch.setattr(proxy_service, "_native_text_delta", lambda *_args, **_kwargs: pytest.fail(
        "The Rust binary must decode the provider stream itself."
    ))
    assert not rust_driver.settings.is_dev
    assert registry.require_available_driver(rust_harness.code) == rust_harness
    monkeypatch.setattr(facade, "_build_task_run_context", AsyncMock(return_value=AgentRunContext()))
    monkeypatch.setattr(executor_service, "executor_instructions", AsyncMock(return_value=""))
    answer = "<p>Synthèse du document fictif.</p>"
    text_wire = provider_code is None and scenario == "text"
    if scenario == "legacy_text":
        runtime_supports = rust_driver.runtime_supports
        monkeypatch.setattr(rust_driver, "runtime_supports", lambda binary, feature: (
            feature != RuntimeFeature.TEXT_WIRE and runtime_supports(binary, feature)
        ))
    inference = (AsyncMock(wraps=rust_driver.run_text_inference) if text_wire else
                 AsyncMock(return_value=AIResult(prompt="Synthetic inference", result=answer)))
    monkeypatch.setattr(rust_driver, "run_text_inference", inference)
    native = provider_code is not None
    with_tool = scenario not in {
        "text", "legacy_text", "length", "cut", "missing_done", "rejected", "late_text", "late_finish",
        "extra_after_done", "stream_error",
    }
    direct_stream = native and not with_tool
    process_lost = scenario in {"read_native_lost", "read_turn_lost"}
    initial_turn_lost = scenario == "initial_turn_lost"
    continued = process_lost or scenario in {"read", "read_cut", "read_missing_done", "ask", "repeat"}
    success = scenario in {"text", "legacy_text", "read", "ask", "direct"}
    recovering = scenario.startswith("resume")
    calls = []
    received_first = asyncio.Event()
    disconnected = asyncio.Event()
    prefix, suffix = answer.split("fictif", maxsplit=1)
    suffix = "fictif" + suffix
    if process_lost or scenario in {"cut", "read_cut", "stream_error"}:
        expected_stream_text = prefix
    else:
        expected_stream_text = "" if scenario in {"rejected", "repeat"} else answer
    usage = {"prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15}
    native_processes = []
    if process_lost or initial_turn_lost or scenario == "cancel":
        create_subprocess = asyncio.create_subprocess_exec

        async def watch_subprocess(*args, **kwargs):
            process = await create_subprocess(*args, **kwargs)
            # The journal is a separate native process. Only these workers
            # own the model transport this scenario kills or drains.
            if args[0] == str(rust_driver.RUNTIME_BINARY) and args[1] in {"read-turn", "chat"}:
                native_processes.append((args[1], process))
            return process

        monkeypatch.setattr(asyncio, "create_subprocess_exec", watch_subprocess)

    provider = None if provider_code is None else await db.scalar(
        select(LLMProvider).where(LLMProvider.catalog_code == provider_code)
    )
    if provider is None:
        provider = LLMProvider(name="Synthetic provider", catalog_code=provider_code)
    provider.base_url = f"http://127.0.0.1:{unused_tcp_port}/v1"
    provider.api_key = get_encryption_service().encrypt("synthetic-key")
    provider.is_active = True
    model_name = "deepseek/deepseek-chat" if provider_code == "openrouter" else "deepseek-chat"
    llm = LLM(provider=provider, code="synthetic", llm_name=model_name,
              label="Synthetic model", cost_per_input_token=1, cost_per_output_token=2)
    db.add(llm)
    await db.commit()
    monkeypatch.setattr(facade, "resolve_execution_model", AsyncMock(return_value=ResolvedModel(
        id=llm.id, code=llm.code, model_name=llm.llm_name, label=llm.label, requested_effort="standard",
    )))

    owner = UserModel(email="rust-runtime@example.test", hashed_password="unused")
    db.add(owner)
    await db.flush()
    agent = Agent(code=f"rust-harness-{uuid4().hex}", first_name="Synthetic", last_name="Agent",
        title=Title(label="Synthetic", gender="F"), user_id=owner.id)
    db.add(agent)
    await db.flush()
    # Qualify the original native route for an agent with no skill catalog.
    skill = await skill_service.get_by_code("galaris")
    await skill_service.set_agent_authorization(skill.id, agent.id, "disabled")
    connection = None
    if native:
        await sync_integrated_service_connections(agent.id)
        connection = await db.scalar(select(Connection).join(ServiceModel).where(
            Connection.agent_id == agent.id, ServiceModel.code == "task",
        ))
        assert connection is not None
        await set_connection_function_state(
            connection.id, "task_get", "ask" if scenario == "ask" else "enabled", commit=False,
        )
    await db.commit()
    assert (await harnesses.get_for_agent(agent.id)).driver_code == "internal"

    async def admit_task():
        token = uuid4()
        objective = "<p>Read the current Task with task_get and report its status.</p>" if with_tool else (
            "<p>Summarize synthetic content.</p>"
        )
        task = Task(label="Synthetic text", objective=objective,
            status=TaskStatus.EXEC, agent=agent, data={}, lease_token=token, attempt_count=1,
            lease_expires_at=datetime.now(timezone.utc) + timedelta(minutes=5))
        db.add(task)
        await db.flush()
        attempt = TaskAttempt(task_id=task.id, attempt_number=1, phase="DISPATCH", data={},
            status="CLAIMED", worker_id="synthetic", lease_token=token)
        db.add(attempt)
        await db.commit()
        return task, attempt

    async def mark_terminal(task, attempt):
        await db.refresh(task)
        task.status = TaskStatus.SUCCESS if success else TaskStatus.ERROR
        task.lease_token = None
        task.lease_expires_at = None
        attempt.status = "SUCCESS" if success else "ERROR"
        attempt.finished_at = datetime.now(timezone.utc)
        await db.commit()

    before, before_attempt = await admit_task()
    assert (await facade.build_run_request(before)).driver_code == "internal"
    await mark_terminal(before, before_attempt)
    selected, cleanup = await harnesses.select_internal(agent.id, rust_harness.code)
    assert selected.driver_code == rust_harness.code and cleanup is None

    task, attempt = await admit_task()
    task_uri = f"galaris://task/{task.id}"
    request = await facade.build_run_request(task)
    assert request.driver_code == rust_harness.code and request.attempt_id == attempt.id
    with pytest.raises(harnesses.HarnessConflictError, match="non-terminal"):
        await harnesses.select_internal(agent.id)

    async def complete(request):
        calls.append((request.headers.get("Authorization"), await request.json()))
        if initial_turn_lost:
            assert calls[-1][1]["stream"] is False
            kind, process = native_processes[0]
            assert kind == "read-turn" and process.returncode is None
            process.kill()
            try:
                await asyncio.Future()
            finally:
                disconnected.set()
        if scenario == "rejected":
            assert "temperature" in calls[-1][1]
            return web.json_response({"error": {
                "message": "Synthetic parameter rejection",
                "code": "unsupported_parameter",
                "param": "temperature",
            }}, status=400)
        message = {"role": "assistant", "content": answer}
        finish_reason = "length" if scenario == "length" else "stop"
        if calls[-1][1]["stream"]:
            response = web.StreamResponse(headers={"Content-Type": "text/event-stream"})
            await response.prepare(request)

            async def chunk(choices, **extra):
                payload = json.dumps({"id": "synthetic-completion", "choices": choices, **extra}, ensure_ascii=False)
                await response.write(f"data: {payload}\n\n".encode())

            await response.write(b": synthetic keepalive\r\n\r\n")
            if scenario == "repeat":
                await chunk([{"index": 0, "delta": {"tool_calls": [{"index": 0, "id": "second-read"}]},
                              "finish_reason": "tool_calls"}])
                await response.write(b"data: [DONE]\n\n")
                return response
            await chunk([{"index": 0, "delta": {"role": "assistant", "content": prefix}, "finish_reason": None}])
            if process_lost or scenario == "cancel":
                try:
                    await asyncio.Future()
                finally:
                    disconnected.set()
            async with asyncio.timeout(10):
                await received_first.wait()
            if scenario in {"cut", "read_cut"}:
                assert request.transport is not None
                request.transport.abort()
                return response
            if scenario == "stream_error":
                await chunk([], usage=usage, error={"code": 429, "message": "Synthetic rate limit"})
                return response
            await chunk([{"index": 0, "delta": {"content": suffix}, "finish_reason": finish_reason}])
            if provider_code == "openrouter":
                # The last OpenRouter accounting frame can repeat the terminal choice.
                await chunk([{
                    "index": 0,
                    "delta": {"role": "assistant", "content": "unexpected text" if scenario == "late_text" else ""},
                    "finish_reason": "length" if scenario == "late_finish" else finish_reason,
                }], usage=usage)
            else:
                await chunk([], usage=usage)
            if scenario not in {"missing_done", "read_missing_done"}:
                await response.write(b"data: [DONE]\n\n")
            if scenario == "extra_after_done":
                await chunk([], usage=usage)
            return response
        if with_tool and scenario != "direct" and (len(calls) == 1 or scenario == "repeat"):
            target = f"galaris://task/{before.id}" if scenario == "wrong_task" else task_uri
            arguments = "{" if scenario == "invalid_json" else json.dumps({"task_id": target})
            message = {"role": "assistant", "content": None, "reasoning_content": "Synthetic reasoning",
                       "tool_calls": [{"id": "synthetic-read", "type": "function",
                                       "function": {"name": "task_get", "arguments": arguments}}]}
            finish_reason = "tool_calls"
        return web.json_response({
            "id": "synthetic-completion",
            "choices": [{"index": 0, "message": message, "finish_reason": finish_reason}],
            "usage": usage,
        })

    app = web.Application()
    app.router.add_post("/v1/chat/completions", complete)
    runner = web.AppRunner(app, handler_cancellation=True)
    await runner.setup()
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        if text_wire:
            # The standalone wire path emits its result after draining the provider stream.
            received_first.set()
        if initial_turn_lost:
            async with asyncio.timeout(10):
                with pytest.raises(HarnessExecutionError, match=r"Rust read-turn.*status -9"):
                    await facade.run(request)
                await disconnected.wait()
            assert [kind for kind, _ in native_processes] == ["read-turn", "chat"]
            assert all(process.returncode is not None for _, process in native_processes)
            ledger = (await db.scalars(select(LLMCall).where(LLMCall.task_id == task.id))).all()
            assert len(ledger) == len(calls) == 1
            assert ledger[0].status == "error" and "read-turn" in ledger[0].error
            await db.refresh(task, attribute_names=["data"])
            checkpoint = facade._read_run_checkpoint(task.data)
            assert checkpoint is not None and not rust_driver.RustCheckpointPolicy().assess(checkpoint).resumable
            assert "task_read" not in checkpoint.data
            assert await db.scalar(select(TaskMcpReceipt).where(TaskMcpReceipt.task_id == task.id)) is None
            inference.assert_not_awaited()
            return
        if scenario == "cancel":
            events = []

            async def consume():
                async with aclosing(facade.stream(request)) as stream:
                    async for event in stream:
                        events.append(event)
                        if event.message is not None and event.message.type == "text":
                            received_first.set()

            consumer = asyncio.create_task(consume())
            try:
                async with asyncio.timeout(10):
                    await received_first.wait()
                    receipt = await facade.cancel(rust_harness.code, request.run_id)
                    assert receipt.scope == "local" and receipt.state == "confirmed"
                    assert [kind for kind, _ in native_processes] == ["read-turn", "chat", "chat"]
                    assert all(process.returncode is not None for _, process in native_processes)
                    assert await facade.cancel(rust_harness.code, request.run_id) == receipt
                    with pytest.raises(asyncio.CancelledError):
                        await consumer
                    await disconnected.wait()
            finally:
                if not consumer.done():
                    consumer.cancel()
                await asyncio.gather(consumer, return_exceptions=True)

            assert [event.message.type for event in events] == ["tool", "text"]
            assert events[-1].message.content == prefix
            ledger = (await db.scalars(select(LLMCall).where(
                LLMCall.task_id == task.id,
            ).order_by(LLMCall.started_at))).all()
            assert [call.status for call in ledger] == ["completed", "cancelled"]
            journal = await read_inference_events(ledger[-1].id, agent_ids={agent.id})
            assert [event.message for event in journal] == [events[-1].message]
            await db.refresh(task, attribute_names=["data"])
            checkpoint = facade._read_run_checkpoint(task.data)
            assert checkpoint is not None and checkpoint.status == "running" and checkpoint.result is None
            with pytest.raises(HarnessCheckpointError, match="cannot be safely replayed"):
                await facade.run(replace(request, resume_checkpoint=checkpoint))
            receipts = (await db.scalars(select(TaskMcpReceipt).where(TaskMcpReceipt.task_id == task.id))).all()
            assert len(receipts) == 1 and receipts[0].acknowledged
            assert len(calls) == 2
            inference.assert_not_awaited()
            return
        if recovering:
            received_first.set()
            first_attempt_id = attempt.id
            stream_text = rust_chat._stream_text
            persist = rust_chat.persist_events
            legacy_final = scenario == "resume_legacy_final"
            journaled_final = scenario in {"resume_final", "resume_legacy_final"}

            async def interrupt_stream(origin, llm, transport, request_body, prompt, system_prompt, on_message):
                assert request_body["tool_choice"] == "none"
                interrupt = origin.attempt_id == first_attempt_id
                if interrupt and scenario in {"resume", "resume_revoked"}:
                    raise TimeoutError("Synthetic interruption before final request admission")
                if interrupt and legacy_final:
                    # Admit and persist the last call through the old non-streaming path.
                    await rust_chat._infer(origin, llm, transport, request_body, prompt, system_prompt)
                    raise TimeoutError("Synthetic interruption after the legacy result was journaled")
                response = await stream_text(origin, llm, transport, request_body, prompt, system_prompt, on_message)
                if interrupt and scenario == "resume_final":
                    raise TimeoutError("Synthetic interruption after the final result was journaled")
                return response

            async def interrupt_journal(call_id, events):
                if scenario == "resume_unknown" and len(calls) == 2 and events[-1]["kind"] == "result":
                    raise TimeoutError("Synthetic interruption before the final result was journaled")
                return await persist(call_id, events)

            monkeypatch.setattr(rust_chat, "_stream_text", interrupt_stream)
            monkeypatch.setattr(rust_chat, "persist_events", interrupt_journal)
            with pytest.raises(HarnessExecutionError, match="Synthetic interruption") as interruption:
                await facade.run(request)
            assert interruption.value.failure.retry == "reconcile"
            original_calls = 1 if scenario in {"resume", "resume_revoked"} else 2
            assert len(calls) == original_calls
            if original_calls == 2:
                assert calls[1][1]["stream"] is not legacy_final
                first_ledger = (await db.scalars(select(LLMCall).where(
                    LLMCall.task_id == task.id,
                ).order_by(LLMCall.started_at))).all()
                assert first_ledger[-1].status == "completed"
                journal = await read_inference_events(first_ledger[-1].id, agent_ids={agent.id})
                assert any(event.message is not None for event in journal)
                assert any(event.result is not None for event in journal) == journaled_final

            await db.refresh(task)
            checkpoint = facade._read_run_checkpoint(task.data)
            assert checkpoint is not None and checkpoint.status == "running"
            operation_id = checkpoint.data["task_read"]["operation_id"]
            assert rust_driver.RustCheckpointPolicy().assess(checkpoint).state == "reconcile"
            task.lease_expires_at = datetime.now(timezone.utc) - timedelta(seconds=1)
            await db.commit()
            monkeypatch.setattr(scheduler, "_last_lease_recovery", 0.0)
            await scheduler._recover_expired_leases()
            await db.refresh(task)
            await db.refresh(attempt)
            assert task.status == TaskStatus.DISPATCH and attempt.status == "RETRY"
            task.next_attempt_at = None
            if scenario == "resume_revoked":
                assert connection is not None
                await set_connection_function_state(connection.id, "task_get", "ask", commit=False)
            await db.commit()

            claim = await scheduler._claim_specific(task.id, priority=0)
            assert claim is not None and claim[-1] != attempt.lease_token
            await scheduler._run_claimed_action(claim[0], claim[1], claim[-1])
            await db.refresh(task)
            receipts = (await db.scalars(select(TaskMcpReceipt).where(TaskMcpReceipt.task_id == task.id))).all()
            assert [(str(item.operation_uuid), item.acknowledged) for item in receipts] == [(operation_id, True)]
            expected_success = scenario == "resume" or journaled_final
            assert len(calls) == (2 if expected_success else original_calls)
            assert task.status == (TaskStatus.SUCCESS if expected_success else TaskStatus.ERROR)
            recovered = task.get_execution_result()
            assert recovered is not None and recovered.success == expected_success
            if expected_success:
                assert recovered.result == answer
                assert recovered.usage.requests == 2 and recovered.usage.tool_calls == 1
                ledger = (await db.scalars(select(LLMCall).where(
                    LLMCall.task_id == task.id, LLMCall.purpose == "agent.exec",
                ).order_by(LLMCall.started_at))).all()
                assert [str(call.id) for call in ledger] == recovered.metadata["llm_call_ids"]
                assert all(call.agent_run_id == request.run_id for call in ledger)
                assert [call.stream for call in ledger] == [False, not legacy_final]
                assert ledger[0].task_attempt_id == first_attempt_id
                assert (ledger[1].task_attempt_id == first_attempt_id) == journaled_final
            else:
                assert recovered.failure is not None and recovered.failure.retry == "never"
            inference.assert_not_awaited()
            return
        if direct_stream or continued:
            events = []
            messages = []
            tool_messages = []
            async with asyncio.timeout(10):
                async for event in facade.stream(request):
                    events.append(event)
                    if event.message is None:
                        continue
                    if event.message.type == "tool":
                        assert not messages and event.message.tool_name == "task_get"
                        tool_messages.append(event.message)
                        continue
                    if not messages:
                        assert len(tool_messages) == int(continued)
                        assert event.message.content == prefix and event.message.stream_complete is False
                        if process_lost:
                            kind, process = native_processes[0 if scenario == "read_turn_lost" else -1]
                            assert kind == ("read-turn" if scenario == "read_turn_lost" else "chat")
                            assert process.returncode is None
                            process.kill()
                        received_first.set()
                    messages.append(event.message)
                if process_lost:
                    await disconnected.wait()
                    assert all(process.returncode is not None for _, process in native_processes)
            assert [event.kind for event in events].count("result") == 1
            assert (result := events[-1].result) is not None
            assert [message for message in result.messages if message.type == "tool"] == tool_messages
            assert len(tool_messages) == int(continued)
            assert "".join(message.content for message in messages) == expected_stream_text
            result_text = [message for message in result.messages if message.type == "text"]
            if messages:
                assert len(result_text) == 1 and result_text[0].content == expected_stream_text
                assert {message.stream_id for message in messages} == {result_text[0].stream_id}
                assert messages[-1].stream_complete is success
            else:
                assert not result_text
        elif text_wire:
            import_module = builtins.__import__

            def without_agent_sdk(name, *args, **kwargs):
                assert name.split(".", 1)[0] != "pydantic_ai" and name not in {
                    "legacy_inference", "legacy_provider_profile", "pydantic_ai_utils",
                }, f"The native Task text wire loaded {name}."
                return import_module(name, *args, **kwargs)

            with monkeypatch.context() as native_only:
                native_only.setattr(builtins, "__import__", without_agent_sdk)
                async with asyncio.timeout(10):
                    result = await facade.run(request)
        else:
            result = await facade.run(request)
    finally:
        await runner.cleanup()
    assert result.success == success
    assert result.metadata["inference_backend"] == (
        "rust_http" if native else "rust_text" if text_wire else "pydantic_ai"
    )
    if native:
        inference.assert_not_awaited()
        count = 2 if continued else 1
        assert len(calls) == count
        (authorization, forwarded) = calls[0]
        assert authorization == "Bearer synthetic-key"
        assert forwarded["model"] == model_name and forwarded["stream"] is direct_stream
        assert [message["role"] for message in forwarded["messages"]] == ["system", "user"]
        if with_tool:
            assert [item["function"]["name"] for item in forwarded["tools"]] == ["task_get"]
        else:
            assert "tools" not in forwarded
        ledger = (await db.scalars(select(LLMCall).where(LLMCall.task_id == task.id).order_by(LLMCall.started_at))).all()
        assert [str(call.id) for call in ledger] == result.metadata["llm_call_ids"]
        assert all(call.task_attempt_id == attempt.id and call.agent_run_id == request.run_id for call in ledger)
        failed_inference = process_lost or scenario in {
            "length", "repeat", "cut", "read_cut", "missing_done", "read_missing_done", "rejected",
            "late_text", "late_finish", "extra_after_done", "stream_error",
        }
        assert ledger[-1].status == ("error" if failed_inference else "completed")
        if scenario in {"late_text", "late_finish"}:
            assert ledger[-1].finish_reason == "stop"
        if scenario == "stream_error":
            assert ledger[-1].input_tokens == usage["prompt_tokens"]
            assert ledger[-1].output_tokens == usage["completion_tokens"]
        if scenario == "read_turn_lost":
            assert "read-turn" in ledger[-1].error and "status -9" in ledger[-1].error
        if direct_stream or continued:
            assert ledger[-1].stream
            journal = await read_inference_events(ledger[-1].id, agent_ids={agent.id})
            assert [event.kind for event in journal].count("result") == 1
            assert [event.message for event in journal[:-1]] == messages
            assert journal[-1].result is not None and journal[-1].result.success is success
            assert journal[-1].result.result == expected_stream_text
        assert result.usage.requests == count
        assert result.usage.tool_calls == int(continued)
        if success:
            assert result.usage.input_tokens == 10 * count and result.usage.output_tokens == 5 * count
            assert result.cost == pytest.approx(0.00002 * count)
        receipts = (await db.scalars(select(TaskMcpReceipt).where(TaskMcpReceipt.task_id == task.id))).all()
        if continued:
            continuation = calls[1][1]
            assert continuation["tool_choice"] == "none"
            assistant, read_result = continuation["messages"][-2:]
            assert assistant["reasoning_content"] == "Synthetic reasoning"
            assert read_result["tool_call_id"] == assistant["tool_calls"][0]["id"] == "synthetic-read"
            outcome = json.loads(read_result["content"])
            assert ledger[0].tool_calls[0]["result"] == read_result["content"]
            if scenario == "ask":
                assert outcome["status"] == "rejected" and not receipts
                assert not (await db.scalars(select(ActionAuthorization).where(
                    ActionAuthorization.context_key == f"task:{task.id}",
                    ActionAuthorization.capability_name == "task_get",
                ))).all()
            else:
                assert outcome == {"status": "completed", "resource_uri": task_uri, "task_status": "EXEC"}
                assert len(receipts) == 1 and receipts[0].acknowledged
        else:
            assert not receipts
    elif text_wire:
        inference.assert_awaited_once()
        assert inference.await_args.args[0].rust_text_wire
        assert len(calls) == 1
        authorization, forwarded = calls[0]
        assert authorization == "Bearer synthetic-key"
        assert forwarded["model"] == model_name and forwarded["stream"] is True
        assert [message["role"] for message in forwarded["messages"]] == ["system", "user"]
        assert "tools" not in forwarded
        ledger = (await db.scalars(select(LLMCall).where(LLMCall.task_id == task.id))).all()
        assert [str(call.id) for call in ledger] == result.metadata["llm_call_ids"]
        assert ledger[0].agent_run_id == request.run_id and ledger[0].status == "completed"
        journal = await read_inference_events(ledger[0].id, agent_ids={agent.id})
        assert journal[-1].result is not None and journal[-1].result.result == answer
        assert result.usage.requests == 1 and result.usage.tool_calls == 0
        assert result.usage.input_tokens == 10 and result.usage.output_tokens == 5
        assert result.cost == pytest.approx(0.00002)
    else:
        assert not calls
        inference.assert_awaited_once()
        sent = inference.await_args.args[0]
        assert sent.task_id == task.id and sent.agent_run_id == request.run_id
        assert sent.request_limit == 1 and sent.allow_profile_fallback is False and not sent.rust_text_wire
    await db.refresh(task, attribute_names=["data"])
    checkpoint = facade._read_run_checkpoint(task.data)
    assert checkpoint is not None
    assert ("task_read" in checkpoint.data) == continued
    if success:
        assert result.result == answer
        assert checkpoint.status == "completed" and checkpoint.result == result
        resumed = await facade.run(replace(request, resume_checkpoint=checkpoint))
        assert resumed == result
    else:
        assert result.failure is not None and result.failure.retry == "never"
        assert checkpoint.status == "running" and checkpoint.result is None
        if scenario == "read_turn_lost":
            with pytest.raises(HarnessCheckpointError, match="cannot be safely replayed"):
                await facade.run(replace(request, resume_checkpoint=checkpoint))
    interrupted = replace(checkpoint, status="running", result=None, data={"version": 1})
    with pytest.raises(HarnessCheckpointError, match="safe recovery"):
        await facade.run(replace(request, resume_checkpoint=interrupted))
    if scenario == "cut":
        await db.refresh(task)
        task.lease_expires_at = datetime.now(timezone.utc) - timedelta(seconds=1)
        await db.commit()
        monkeypatch.setattr(scheduler, "_last_lease_recovery", 0.0)
        await scheduler._recover_expired_leases()
        await db.refresh(task)
        assert task.status == TaskStatus.ERROR and task.next_attempt_at is None
    assert len(calls) == (2 if continued else int(native or text_wire))
    assert inference.await_count == (0 if native else 1)

    if scenario != "cut":
        await mark_terminal(task, attempt)
    restored, cleanup = await harnesses.select_internal(agent.id)
    assert restored.driver_code == "internal" and cleanup is None
    after, _ = await admit_task()
    assert (await facade.build_run_request(after)).driver_code == "internal"
