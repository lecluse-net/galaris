"""Qualify the native Task loop at the provider and durable receipt boundaries."""

import asyncio
import builtins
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
from app.document import document_service
from app.harness import rust_driver, rust_task_loop
from app.llm import LlmProfile, proxy_service
from app.llm.models import LLMCall, LLMCallEvent
from app.llm.provider_models import LLM, LLMProvider
from app.services import ServiceModel, sync_integrated_service_connections
from app.services.models import TaskMcpReceipt
from app.skill import skill_service
from app.task import scheduler
from app.task.models import Task, TaskAttempt, TaskStatus
from core.user import UserModel
from core.util import get_encryption_service
from tests import conftest as inference_fixtures


chat_completions_sse = inference_fixtures.chat_completions_sse
responses_sse = inference_fixtures.responses_sse


@pytest.mark.asyncio
@pytest.mark.parametrize("scenario, provider_code", [
    (scenario, provider) for provider in ["openrouter", "deepseek"]
    for scenario in ["stream", "resume", "revoked", "wrong_target", "cancel"]
] + [(scenario, "openai-api") for scenario in (
    "text", "text_resume", "text_high", "text_high_resume", "text_high_standard_fallback", "unhandled_attachment",
    "scoped_list", "scoped_list_resume", "scoped_list_revoked",
)] + [(scenario, "deepseek") for scenario in ("profiled_chat_resume", "legacy_chat_resume")]
   + [(scenario, "xai") for scenario in ("resume", "revoked")])
async def test_native_task_preserves_provider_turns_and_receipts(
    inference_db, monkeypatch, unused_tcp_port, responses_sse, chat_completions_sse, scenario, provider_code,
):
    db = inference_db
    chat = provider_code == "deepseek"
    xai = provider_code == "xai"
    profiled_chat = scenario == "profiled_chat_resume"
    private_reasoning = "Synthetic private reasoning."
    scoped_list = scenario.startswith("scoped_list")
    text_only = provider_code == "openai-api" and not scoped_list
    tool_names = [] if text_only else ["file_list"] if scoped_list else ["file_info", "file_read"]
    high_effort = scenario.startswith("text_high")
    standard_fallback = scenario == "text_high_standard_fallback"
    unhandled_attachment = scenario == "unhandled_attachment"
    monkeypatch.setattr(rust_driver.settings, "APP_ENV", "prod" if xai else "dev")
    if scenario == "legacy_chat_resume":
        # Produce the initial checkpoint with the renderer frozen by older images,
        # then resume using the current binary without opting the old run in.
        original_profile = rust_task_loop.chat_loop_profile
        monkeypatch.setattr(rust_task_loop, "chat_loop_profile", lambda *_args: None)
    if unhandled_attachment:
        monkeypatch.setattr(rust_task_loop, "rust_turn_protocol", lambda *_args: None)
    monkeypatch.setitem(registry._DRIVER_SPECS, rust_driver.RUST_HARNESS.code, rust_driver.RUST_HARNESS)
    monkeypatch.setattr(facade, "_build_task_run_context", AsyncMock(return_value=AgentRunContext()))
    monkeypatch.setattr(executor_service, "executor_instructions", AsyncMock(return_value=""))
    fallback = AsyncMock(side_effect=AssertionError("The admitted Task must run through the native tool loop."))
    monkeypatch.setattr(rust_driver, "run_rust_task_text", fallback)
    standalone_text = AsyncMock(side_effect=AssertionError("The Task must keep its native loop, not run standalone text."))
    monkeypatch.setattr(rust_driver, "run_text_inference", standalone_text)

    # Do not import a legacy adapter to spy on it: the SDK-free image must
    # collect this test, and the guard must also catch cached-module imports.
    sdk_imports: list[str] = []
    import_module = builtins.__import__
    legacy_adapters = {"legacy_inference", "legacy_protocol_decoder", "pydantic_ai_utils"}
    legacy_modules = {f"app.llm.{adapter}" for adapter in legacy_adapters}

    def require_native_import(name, globals=None, locals=None, fromlist=(), level=0):
        package = (globals or {}).get("__package__") or ""
        if (name == "pydantic_ai" or name.startswith("pydantic_ai.") or name in legacy_modules
                or (name == "app.llm" and legacy_adapters.intersection(fromlist or ()))
                or (level and package == "app.llm" and
                    (name in legacy_adapters or legacy_adapters.intersection(fromlist or ())))):
            sdk_imports.append(name)
            raise ImportError(f"The native Task must not import {name}.")
        return import_module(name, globals, locals, fromlist, level)

    def no_python_argument_repair(*_args):
        raise AssertionError("The native Responses transport must normalize arguments in Rust.")

    monkeypatch.setattr(proxy_service, "complete_function_argument_deltas", no_python_argument_repair)

    provider = await db.scalar(select(LLMProvider).where(LLMProvider.catalog_code == provider_code))
    if provider is None:
        provider = LLMProvider(name="Synthetic provider", catalog_code=provider_code)
        db.add(provider)
    provider.base_url = f"http://127.0.0.1:{unused_tcp_port}/v1"
    provider.api_key = get_encryption_service().encrypt("synthetic-key")
    provider.is_active = True
    llm = LLM(
        provider=provider, code=f"task-loop-{uuid4().hex}", llm_name={
            "deepseek": "deepseek-v4-pro" if profiled_chat else "deepseek-chat",
            "openrouter": "deepseek/deepseek-chat",
            "openai-api": "gpt-5.4",
            "xai": "grok-4.6",
        }[provider_code],
        label="Synthetic loop model", cost_per_input_token=1, cost_per_output_token=2,
    )
    owner = UserModel(email="rust-task-loop@example.test", hashed_password="unused")
    db.add_all([owner, llm])
    await db.flush()
    agent = Agent(
        code=f"rust-loop-{uuid4().hex}", first_name="Synthetic", last_name="Agent",
        title=Title(label="Synthetic", gender="F"), user_id=owner.id, agent_driver=rust_driver.RUST_HARNESS.code,
    )
    db.add(agent)
    await db.flush()
    if high_effort:
        standard = llm
        if not standard_fallback:
            standard = LLM(
                provider=provider, code=f"standard-loop-{uuid4().hex}", llm_name="gpt-5.4-mini",
                label="Synthetic standard model", cost_per_input_token=1, cost_per_output_token=2,
            )
            db.add(standard)
            await db.flush()
        profile = LlmProfile(
            label="Synthetic executor tiers", text_standard_llm_id=standard.id,
            text_high_llm_id=None if standard_fallback else llm.id,
            text_standard_reasoning_effort="low", text_high_reasoning_effort="high",
        )
        db.add(profile)
        await db.flush()
        agent.profile_id = profile.id
    # This route qualifies document reads with an empty skill catalog.
    skill = await skill_service.get_by_code("galaris")
    await skill_service.set_agent_authorization(skill.id, agent.id, "disabled")
    await sync_integrated_service_connections(agent.id)
    document = await document_service.create_document(
        owner_agent_id=agent.id, title="Synthetic specimen", content="<p>Three synthetic entries.</p>", task_id=None,
    )
    uri = f"document://{document.id}"
    token = uuid4()
    data = {"plan_tools": tool_names} if tool_names else {}
    if unhandled_attachment:
        data["resource_uris"] = [uri]
    task = Task(
        label="Synthetic report",
        objective=("<p>Describe the fictitious report in a sentence.</p>" if text_only else
                   "<p>List the available Documents.</p>" if scoped_list else
                   f'<p>Read <a href="{uri}">the specimen</a> and report its entries.</p>'),
        status=TaskStatus.EXEC, agent=agent, effort="high" if high_effort else "standard",
        data=data,
        lease_token=token, attempt_count=1, lease_expires_at=datetime.now(timezone.utc) + timedelta(minutes=5),
    )
    db.add(task)
    await db.flush()
    attempt = TaskAttempt(task_id=task.id, attempt_number=1, phase="DISPATCH", data={},
                          status="CLAIMED", worker_id="synthetic", lease_token=token)
    db.add(attempt)
    await db.commit()
    if not high_effort:
        monkeypatch.setattr(facade, "resolve_execution_model", AsyncMock(return_value=ResolvedModel(
            id=llm.id, code=llm.code, model_name=llm.llm_name, label=llm.label, requested_effort="standard",
            reasoning_effort="high" if xai else None,
        )))
    request = await facade.build_run_request(task)
    if high_effort:
        assert request.effort == "high" and request.model.id == llm.id
        assert request.model.fallback_used is standard_fallback
        assert request.model.executor_profile_effort == ("standard" if standard_fallback else "high")
    calls = []
    answer = "<p>This is a fictitious report.</p>" if text_only else "<p>The specimen contains three entries.</p>"
    first_text = asyncio.Event()
    disconnected = asyncio.Event()

    async def responses(incoming):
        body = await incoming.json()
        assert incoming.headers.get("Authorization") == "Bearer synthetic-key"
        assert body["stream"] is True
        index = len(calls)
        calls.append(body)
        if xai:
            assert body["model"] == llm.llm_name
            assert body["store"] is False and body["include"] == ["reasoning.encrypted_content"]
            assert body["reasoning"] == {"effort": "high"}
            assert [(item["id"], item["encrypted_content"]) for item in body["input"] if item.get("type") == "reasoning"
                    ] == [(f"reason-{i}", f"xai-encrypted-state-{i}") for i in range(index)]
        if text_only:
            assert index == 0 and not body.get("tools")
            assert body["store"] is False and body["include"] == ["reasoning.encrypted_content"]
            if high_effort:
                assert body["model"] == llm.llm_name
                assert body["reasoning"]["effort"] == ("low" if standard_fallback else "high")
        if chat:
            receipts = [item for item in body["messages"] if item.get("role") == "tool"]
            assistants = [item for item in body["messages"] if item.get("role") == "assistant"]
            assert [item["tool_calls"][0]["id"] for item in assistants] == [f"call-{i}" for i in range(index)]
            expected = [private_reasoning, ""] if profiled_chat else ["Check the synthetic evidence."] * 2
            assert [item["reasoning_content"] for item in assistants] == expected[:index]
        else:
            receipts = [item for item in body["input"] if item.get("type") == "function_call_output"]
        assert [item["tool_call_id" if chat else "call_id"] for item in receipts] == [f"call-{i}" for i in range(index)]
        content_key = "content" if chat else "output"
        if receipts:
            assert "Synthetic specimen" in receipts[0][content_key]
        if index < len(tool_names):
            name = tool_names[index]
            assert {item["function"]["name"] if chat else item["name"] for item in body["tools"]} == set(tool_names)
            target = "document://" if scoped_list else f"document://{uuid4()}" if scenario == "wrong_target" else uri
            item = {"id": f"tool-{index}", "type": "function_call", "status": "completed",
                    "call_id": f"call-{index}", "name": name, "arguments": json.dumps({"uri": target})}
        else:
            if scoped_list:
                assert index == 1 and uri in receipts[0][content_key]
            elif not text_only:
                assert index == 2 and "Three synthetic entries" in receipts[1][content_key]
            item = {"id": "answer", "type": "message", "role": "assistant", "status": "completed",
                    "content": [{"type": "output_text", "annotations": [], "text": answer}]}
        if chat:
            wire = chat_completions_sse(
                body["model"], text=answer,
                tool=(item["name"], item["call_id"], item["arguments"]) if index < 2 else None,
                terminal=scenario != "cancel" or index != 2,
            )
            if profiled_chat:
                # The first thinking tag is split across deltas. One tool
                # turn has no thought at all, so the next request must still
                # send the provider's required empty reasoning field.
                patched = []
                for position, line in enumerate(wire.strip().split("\n\n")):
                    if line == "data: [DONE]":
                        patched.append(line)
                        continue
                    payload = json.loads(line.removeprefix("data: "))
                    delta = payload["choices"][0]["delta"]
                    delta.pop("reasoning_content", None)
                    if index == 0 and position < 2:
                        delta["content"] = "<th" if position == 0 else f"ink>{private_reasoning}</think>"
                    elif index == 2 and "content" in delta:
                        delta["content"] = f"<think>{private_reasoning}</think>" + delta["content"]
                    patched.append("data: " + json.dumps(payload))
                wire = "\n\n".join(patched) + "\n\n"
        else:
            output = [item]
            if xai and index < len(tool_names):
                output.insert(0, {"type": "reasoning", "id": f"reason-{index}", "status": "completed",
                                  "summary": [], "encrypted_content": f"xai-encrypted-state-{index}"})
            wire = responses_sse({
                "id": f"response-{index}", "object": "response", "created_at": 1,
                "status": "completed", "model": body["model"], "output": output,
                "usage": {"input_tokens": 12, "output_tokens": 3, "total_tokens": 15},
            }, empty_terminal=True)
        if index < len(tool_names) and not chat:
            adjusted = []
            for line in wire.splitlines(keepends=True):
                if line.startswith("data: "):
                    payload = json.loads(line[6:])
                    if payload["type"] == "response.function_call_arguments.delta":
                        # The provider sends only a prefix, then completes the
                        # tool arguments in its done event.
                        payload["delta"] = payload["delta"][:4]
                        line = f"data: {json.dumps(payload)}\n"
                adjusted.append(line)
            wire = "".join(adjusted)
        if scenario == "cancel" and index == 2:
            response = web.StreamResponse(headers={"Content-Type": "text/event-stream"})
            await response.prepare(incoming)
            partial = wire if chat else wire.rsplit("\n\ndata: ", 1)[0] + "\n\n"
            await response.write(partial.encode())
            try:
                await asyncio.Future()
            finally:
                disconnected.set()
        return web.Response(text=wire, content_type="text/event-stream")

    server = web.Application()
    server.router.add_post("/v1/chat/completions" if chat else "/v1/responses", responses)
    runner = web.AppRunner(server, handler_cancellation=True)
    await runner.setup()
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        monkeypatch.setattr(builtins, "__import__", require_native_import)
        async with asyncio.timeout(30):
            if scenario in {"resume", "revoked", "text_resume", "text_high_resume",
                            "profiled_chat_resume", "legacy_chat_resume",
                            "scoped_list_resume", "scoped_list_revoked"}:
                relay = rust_task_loop.relay_native_turn

                async def interrupt(*args, **kwargs):
                    result = await relay(*args, **kwargs)
                    interrupted_at = 1 if text_only else 2
                    if len(calls) == interrupted_at and not kwargs["replay"]:
                        raise TimeoutError("Synthetic interruption after provider commit")
                    return result

                monkeypatch.setattr(rust_task_loop, "relay_native_turn", interrupt)
                with pytest.raises(HarnessExecutionError, match="Synthetic interruption"):
                    await facade.run(request)
                if scenario == "legacy_chat_resume":
                    monkeypatch.setattr(rust_task_loop, "chat_loop_profile", original_profile)
                await db.refresh(task)
                checkpoint = facade._read_run_checkpoint(task.data)
                assert rust_driver.RustCheckpointPolicy().assess(checkpoint).state == "reconcile"
                if not text_only and not scoped_list:
                    first_operation = checkpoint.data["task_loop"]["inferences"][0]["receipts"][0]["operation_id"]
                elif scoped_list:
                    [saved_receipt] = (await db.scalars(select(TaskMcpReceipt).where(TaskMcpReceipt.task_id == task.id))).all()
                    first_operation = str(saved_receipt.operation_uuid)
                task.lease_expires_at = datetime.now(timezone.utc) - timedelta(seconds=1)
                await db.commit()
                monkeypatch.setattr(scheduler, "_last_lease_recovery", 0.0)
                await scheduler._recover_expired_leases()
                await db.refresh(task)
                assert task.status == TaskStatus.DISPATCH
                task.next_attempt_at = None
                if scenario.endswith("revoked"):
                    connection = await db.scalar(select(Connection).join(ServiceModel).where(
                        Connection.agent_id == agent.id, ServiceModel.code == "file_sharing",
                    ))
                    assert connection is not None
                    await set_connection_function_state(
                        connection.id, tool_names[0], "disabled" if scoped_list else "ask", commit=False,
                    )
                await db.commit()
                claim = await scheduler._claim_specific(task.id, priority=0)
                assert claim is not None
                await scheduler._run_claimed_action(claim[0], claim[1], claim[-1])
                await db.refresh(task)
                result = task.get_execution_result()
                assert result is not None and result.success is (not scenario.endswith("revoked"))
            elif scenario == "wrong_target":
                with pytest.raises(HarnessExecutionError):
                    await facade.run(request)
            elif scenario == "cancel":
                async def consume():
                    async with aclosing(facade.stream(request)) as events:
                        async for event in events:
                            if event.message is not None and event.message.type == "text":
                                first_text.set()

                consumer = asyncio.create_task(consume())
                try:
                    await first_text.wait()
                    cancellation = await facade.cancel(rust_driver.RUST_HARNESS.code, request.run_id)
                    assert cancellation.state == "confirmed"
                    with pytest.raises(asyncio.CancelledError):
                        await consumer
                    await disconnected.wait()
                finally:
                    consumer.cancel()
                    await asyncio.gather(consumer, return_exceptions=True)
            elif unhandled_attachment:
                [event] = [event async for event in facade.stream(request)]
                assert event.kind == "result" and event.result is not None and not event.result.success
                assert event.result.failure is not None and event.result.failure.code == "configuration"
                assert "attachments" in event.result.failure.message
            else:
                events = [event async for event in facade.stream(request)]
                [result] = [event.result for event in events if event.kind == "result"]
                assert result is not None and result.success, result
                assert [event.message.tool_name for event in events if event.message and event.message.type == "tool"] == tool_names
                assert "".join(event.message.content for event in events if event.message and event.message.type == "text") == answer
                assert events[-1].result == result
                if text_only:
                    completions = [event.message for event in events if event.message and event.message.stream_complete]
                    assert len(completions) == 1 and completions[0].stream_id == result.messages[-1].stream_id
    finally:
        await runner.cleanup()

    receipts = (await db.scalars(select(TaskMcpReceipt).where(TaskMcpReceipt.task_id == task.id))).all()
    ledger = (await db.scalars(select(LLMCall).where(LLMCall.task_id == task.id).order_by(LLMCall.started_at))).all()
    for call in ledger:
        rows = (await db.scalars(select(LLMCallEvent).where(LLMCallEvent.call_id == call.id)
                                 .order_by(LLMCallEvent.sequence))).all()
        terminal = rows[-1].payload
        assert terminal["kind"] == "result"
        assert terminal["result"]["metadata"]["stream_decoder"] == "rust"
        assert terminal["result"]["metadata"]["llm_call_id"] == str(call.id)
        if call.status == "completed":
            messages = terminal["result"]["messages"]
            if text_only:
                assert "".join(message["content"] for message in messages) == answer
            elif call.id == ledger[0].id:
                [message] = [message for message in messages if message["tool_call_external_id"]]
                assert message["tool_name"] == tool_names[0]
                assert message["tool_call_external_id"] == "call-0"
                assert message["tool_arguments"]["uri"].startswith("document://")
            elif len(calls) == len(tool_names) + 1 and call.id == ledger[-1].id:
                assert "".join(message["content"] for message in messages if message["type"] == "text") == answer
                if profiled_chat:
                    assert "".join(message["content"] for message in messages if message["tool_name"] == "thinking") == private_reasoning
    if unhandled_attachment:
        assert not calls and not receipts and not ledger
    elif scenario == "wrong_target":
        assert len(calls) == 1 and not receipts
    elif scenario == "cancel":
        assert [call.status for call in ledger] == ["completed", "completed", "cancelled"]
        await db.refresh(task)
        checkpoint = facade._read_run_checkpoint(task.data)
        assert checkpoint is not None and checkpoint.status == "running" and checkpoint.result is None
    elif scenario.endswith("revoked"):
        assert len(calls) == 2
        assert [(str(row.operation_uuid), row.acknowledged) for row in receipts] == [(first_operation, True)]
    elif text_only:
        assert len(calls) == len(ledger) == 1 and not receipts
        assert result.success and result.result == answer
        assert result.usage.requests == 1 and result.usage.tool_calls == 0
        assert result.metadata["llm_call_ids"] == [str(ledger[0].id)]
        assert ledger[0].agent_run_id == request.run_id
    else:
        assert len(calls) == len(tool_names) + 1 and result.success and result.result == answer
        assert result.metadata["inference_backend"] == ("rust_task_effects" if scoped_list else "rust_task_loop")
        assert result.usage.requests == len(tool_names) + 1 and result.usage.tool_calls == len(tool_names)
        assert {row.tool_name for row in receipts if row.acknowledged} == set(tool_names)
        assert len(receipts) == len(tool_names)
        assert [str(call.id) for call in ledger] == result.metadata["llm_call_ids"]
        assert all(call.agent_run_id == request.run_id for call in ledger)
        if scenario == "resume":
            assert ledger[-1].task_attempt_id != attempt.id
        if scenario.endswith("resume"):
            assert str(next(row.operation_uuid for row in receipts if row.tool_name == tool_names[0])) == first_operation
    fallback.assert_not_awaited()
    standalone_text.assert_not_awaited()
    assert not sdk_imports
    if high_effort:
        assert ("EXEC", "high") in rust_driver.RUST_HARNESS.pipeline_policy.dispatch_choices()
