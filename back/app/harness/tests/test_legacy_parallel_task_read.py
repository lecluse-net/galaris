"""Reconcile two actual reads from a historical SDK attempt."""

import asyncio
import json
from base64 import b64decode
from datetime import datetime, timedelta, timezone
from importlib.util import find_spec
from unittest.mock import AsyncMock
from uuid import uuid4

from aiohttp import web
from fastapi.responses import StreamingResponse
import pytest
from sqlalchemy import select

from app.agent import HarnessCheckpointError, executor_service, facade
from app.agent.contracts import AIMessage, AgentRunCheckpoint, AgentRunContext, ExecutionResult, ResolvedModel
from app.agent.models import Agent, Title
from app.connection import Connection
from app.connection.facade import set_connection_function_state
from app.harness.checkpoint import HarnessRunCheckpoint
from app.llm.contracts import ProtocolInferenceRequest
from app.llm.models import LLMCall, LLMCallEvent, LLMInferenceAttempt
from app.llm.protocol_inference import protocol_response, read_completed_protocol_stream
from app.llm.provider_models import LLM, LLMProvider
from app.services import ServiceModel, execute_native_mcp_tool, sync_integrated_service_connections
from app.services.models import TaskMcpReceipt
from app.task import mcp as task_mcp
from app.task.models import Task, TaskAttempt, TaskAttemptStatus, TaskStatus
from core.user import UserModel
from core.util import get_encryption_service


pytestmark = pytest.mark.skipif(find_spec("pydantic_ai") is not None, reason="Requires SDK-free backend qualification.")


@pytest.mark.asyncio
@pytest.mark.parametrize("scenario", [
    "complete", "right_reassigned", "service_revoked", "reversed_returns", "crossed_value",
    "duplicate_ledger_id", "ambiguous_effect", "unfinished_stream", "expired", "reversed_trace",
    *(f"sequential_{case}" for case in (
        "complete", "right_reassigned", "service_revoked", "crossed_value", "broken_prefix",
        "wrong_middle_id", "ambiguous_effect", "unfinished_middle", "unfinished_stream", "expired",
    )),
])
async def test_two_recorded_reads_restore_one_answer_without_another_effect(
    inference_db, monkeypatch, unused_tcp_port, scenario,
) -> None:
    db = inference_db
    sequential = scenario.startswith("sequential_")
    scenario = scenario.removeprefix("sequential_")
    count = 3 if sequential else 2
    suffix = uuid4().hex
    provider = await db.scalar(select(LLMProvider).where(LLMProvider.catalog_code == "mistral"))
    if provider is None:
        provider = LLMProvider(name="Synthetic Mistral", catalog_code="mistral")
    provider.base_url = f"http://127.0.0.1:{unused_tcp_port}/v1"
    provider.api_key = get_encryption_service().encrypt("synthetic-v5-two-reads")
    provider.is_active = True
    model = LLM(provider=provider, code=f"legacy-pair-{suffix}", llm_name="mistral-small-2503",
                label="Synthetic read model", cost_per_input_token=1.0, cost_per_output_token=2.0)
    requester = UserModel(email=f"pair-{suffix}@example.test", hashed_password="unused")
    title = Title(label="Synthetic paired reader", gender="F")
    db.add_all([model, requester, title])
    await db.flush()
    agent = Agent(code=f"pair-{suffix}", first_name="Synthetic", last_name="Reader",
                  title_id=title.id, agent_driver="internal", user_id=requester.id)
    outsider = Agent(code=f"outsider-{suffix}", first_name="Synthetic", last_name="Outsider", title_id=title.id)
    db.add_all([agent, outsider])
    await db.flush()
    await sync_integrated_service_connections(agent.id)
    observed_at = datetime.now(timezone.utc)
    prompt, answer = "Compare both fictional Tasks.", "The left Task succeeded and the right Task failed."
    running = Task(label="Compare synthetic work", objective=f"<p>{prompt}</p>", status=TaskStatus.EXEC,
                   agent=agent, requester_user_id=requester.id, data={}, attempt_count=1,
                   lease_token=uuid4(), lease_expires_at=observed_at + timedelta(minutes=5))
    left = Task(label="Synthetic left", objective="<p>Left resource.</p>", status=TaskStatus.SUCCESS, agent=agent, data={})
    right = Task(label="Synthetic right", objective="<p>Right resource.</p>", status=TaskStatus.ERROR, agent=agent, data={})
    db.add_all([running, left, right])
    await db.flush()
    previous = TaskAttempt(task_id=running.id, attempt_number=1, phase="EXEC", data={},
                           status="CLAIMED", worker_id="synthetic", lease_token=running.lease_token)
    db.add(previous)
    await db.commit()
    monkeypatch.setattr(facade, "resolve_execution_model", AsyncMock(return_value=ResolvedModel(
        id=model.id, code=model.code, model_name=model.llm_name, label=model.label, requested_effort="standard",
    )))
    monkeypatch.setattr(facade, "_build_task_run_context", AsyncMock(return_value=AgentRunContext()))
    monkeypatch.setattr(executor_service, "executor_instructions", AsyncMock(return_value=""))
    original = await facade.build_run_request(running)
    assert original.attempt_id == previous.id and original.save_checkpoint is not None
    await HarnessRunCheckpoint(original, result_factory=lambda: ExecutionResult(prompt=prompt)).begin_run()
    args = [{"task_id": f"galaris://task/{task.id}"} for task in (left, right)]
    call_ids = ["A1b2C3d4E", "F5g6H7i8J"]
    tool_calls = [
        {"id": call_id, "type": "function", "function": {
            "name": "task_get", "arguments": json.dumps(params, separators=(",", ":")),
        }}
        for call_id, params in zip(call_ids, args, strict=True)
    ]
    first, middle, terminal = "mistral-synthetic-first", "mistral-synthetic-middle", "mistral-synthetic-text"
    read_exchanges = [first, middle if sequential else first]
    provider_calls = []

    async def generation(incoming):
        body = await incoming.json()
        provider_calls.append(body)
        assert incoming.headers["Authorization"] == "Bearer synthetic-v5-two-reads"
        assert body["model"] == model.llm_name and body["parallel_tool_calls"] is (not sequential)
        index = len(provider_calls) - 1
        is_read = index < count - 1
        if is_read:
            emitted = tool_calls[index:index + 1] if sequential else tool_calls
            deltas = [
                ({"role": "assistant", "tool_calls": [{"index": i, **call} for i, call in enumerate(emitted)]}, None),
                ({}, "tool_calls"),
            ]
        else:
            assert len(provider_calls) == count
            assert [part["role"] for part in body["messages"]] == (
                ["user", "assistant", "tool", "assistant", "tool"] if sequential
                else ["user", "assistant", "tool", "tool"]
            )
            deltas = [({"role": "assistant", "content": answer}, None), ({}, "stop")]
        frames = [{"choices": [{"index": 0, "delta": delta, "finish_reason": stop}]} for delta, stop in deltas]
        prompt_tokens, completion_tokens = 12 + index, 3 + 2 * index
        frames.append({"choices": [], "usage": {"prompt_tokens": prompt_tokens, "completion_tokens": completion_tokens,
                                               "total_tokens": prompt_tokens + completion_tokens}})
        text = "".join("data: " + json.dumps({
            "id": read_exchanges[index] if is_read else terminal, "object": "chat.completion.chunk", "created": 1,
            "model": model.llm_name, **frame,
        }) + "\n\n" for frame in frames) + "data: [DONE]\n\n"
        return web.Response(text=text, content_type="text/event-stream")

    body = {"model": model.code, "stream": True, "parallel_tool_calls": not sequential,
            "messages": [{"role": "user", "content": prompt}], "stream_options": {"include_usage": True},
            "tool_choice": "auto", "tools": [{"type": "function", "function": {
                "name": "task_get", "description": "", "strict": True,
                "parameters": {"type": "object", "additionalProperties": False,
                               "properties": {"task_id": {"type": "string"}}, "required": ["task_id"]},
            }}]}
    submitted = []

    def call_and_return(index, result):
        return [
            {"role": "assistant", "content": None, "tool_calls": [tool_calls[index]]},
            {"role": "tool", "tool_call_id": call_ids[index],
             "content": json.dumps(result, separators=(",", ":"), ensure_ascii=False)},
        ]

    async def submit(payload):
        key = uuid4()
        request = ProtocolInferenceRequest(
            llm_id=model.id, agent_id=agent.id, task_id=running.id, task_attempt_id=previous.id,
            agent_run_id=original.run_id, purpose="agent.exec", prompt=prompt, protocol="chat",
            sdk_request=True, allow_profile_fallback=False, profile_fallback_resolved=True, body=payload,
        )
        response = await protocol_response(request, inference_id=key)
        assert isinstance(response, StreamingResponse)
        chunks = [chunk async for chunk in response.body_iterator]
        assert b"[DONE]" in b"".join(chunks)
        submitted.append((key, request, chunks))

    app = web.Application()
    app.router.add_post("/v1/chat/completions", generation)
    runner = web.AppRunner(app)
    await runner.setup()
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        async with asyncio.timeout(30):
            await submit(body)
            results = []
            # Reverse real completion order on the single parallel turn.
            for index in (range(2) if sequential else (1, 0)):
                params = args[index]
                result = await execute_native_mcp_tool(
                    agent.id, runtime="internal", task_id=running.id, tool_name="task_get", arguments=params,
                    enabled_read_only=True,
                )
                assert isinstance(result, dict) and result["resource_uri"] == params["task_id"]
                if sequential:
                    results.append(result)
                    if index == 0:
                        await submit({**body, "messages": [*body["messages"], *call_and_return(index, result)]})
                else:
                    results.insert(0, result)
            assert [result["id"] for result in results] == [str(left.id), str(right.id)]
            current_time = observed_at.isoformat()
            operations = [str(uuid4()), str(uuid4())]
            turns = [(first, [0]), (middle, [1])] if sequential else [(first, [0, 1])]
            history = [{"kind": "request", "parts": [{"part_kind": "user-prompt", "content": prompt}]}]
            for exchange, indices in turns:
                history.extend([
                    {"kind": "response", "run_id": "sdk-pair", "timestamp": current_time, "provider_response_id": exchange,
                     "parts": [{"part_kind": "tool-call", "tool_name": "task_get", "id": None,
                                "tool_call_id": call_ids[i], "args": tool_calls[i]["function"]["arguments"]} for i in indices]},
                    {"kind": "request", "parts": [{"part_kind": "tool-return", "tool_name": "task_get",
                        "tool_call_id": call_ids[i], "outcome": "success", "content": results[i]} for i in indices]},
                ])
            effects = [{
                "id": operation, "operation_id": operation, "tool_call_id": call_id, "tool_name": "task_get",
                "started_at": current_time, "response_ref": json.dumps(["sdk-pair", current_time, exchange]),
                "arguments": params, "status": "completed", "outcome": "returned", "result": result,
                "policy_version": 5, "effect_policy": "read", "concurrency_policy": "safe",
            } for operation, call_id, params, result, exchange in zip(
                operations, call_ids, args, results, read_exchanges, strict=True,
            )]
            if scenario == "ambiguous_effect":
                effects[1]["status"] = "outcome_unknown"
            trace = [
                AIMessage(type="tool", tool_name="task_get", content=f"Observed synthetic Task {index + 1}.",
                          tool_call_external_id=call_id)
                for index, call_id in enumerate(call_ids)
            ]
            await original.save_checkpoint(AgentRunCheckpoint(
                driver_code="internal", runtime_run_id=str(original.run_id), status="running",
                result=ExecutionResult(prompt=prompt, tools_used=["task_get", "task_get"],
                                       messages=trace[::-1] if scenario == "reversed_trace" else trace),
                data={"version": 5, "resume_safe": True, "execution_strategy": "direct",
                      "message_history": history, "effects": effects},
            ))
            values = results[::-1] if scenario == "crossed_value" else results
            if sequential:
                prefix = [{"role": "user", "content": "Changed earlier observation."}] if scenario == "broken_prefix" else body["messages"]
                await submit({**body, "messages": [*prefix, *call_and_return(0, values[0]), *call_and_return(1, values[1])]})
            else:
                returned = [call_and_return(index, value)[1] for index, value in enumerate(values)]
                await submit({**body, "messages": [
                    *body["messages"], {"role": "assistant", "content": None, "tool_calls": tool_calls},
                    *(returned[::-1] if scenario == "reversed_returns" else returned),
                ]})
        assert not (await db.scalars(select(TaskMcpReceipt).where(TaskMcpReceipt.task_id == running.id))).all()
        if scenario == "duplicate_ledger_id":
            ledger = await db.scalar(select(LLMCall).join(
                LLMInferenceAttempt, LLMInferenceAttempt.id == LLMCall.inference_attempt_id,
            ).where(LLMInferenceAttempt.inference_id == submitted[0][0]))
            assert ledger is not None and [call["id"] for call in ledger.tool_calls] == call_ids
            ledger.tool_calls = [ledger.tool_calls[0], {**ledger.tool_calls[1], "id": call_ids[0]}]
        if scenario == "wrong_middle_id":
            ledger = await db.scalar(select(LLMCall).join(
                LLMInferenceAttempt, LLMInferenceAttempt.id == LLMCall.inference_attempt_id,
            ).where(LLMInferenceAttempt.inference_id == submitted[1][0]))
            assert ledger is not None and ledger.upstream_request_id == middle
            ledger.upstream_request_id = first
        stop_at = 1 if scenario == "unfinished_middle" else count - 1 if scenario == "unfinished_stream" else None
        if stop_at is not None:
            done = await db.scalar(select(LLMCallEvent).where(
                LLMCallEvent.inference_id == submitted[stop_at][0], LLMCallEvent.payload["kind"].astext == "wire",
            ).order_by(LLMCallEvent.inference_sequence.desc()).limit(1))
            assert done is not None and b"[DONE]" in b64decode(done.payload["wire"]["data"])
            await db.delete(done)
        await db.refresh(running)
        await db.refresh(previous, attribute_names=["data"])
        interrupted = running.data[facade.RUN_CHECKPOINT_DATA_KEY]
        assert previous.data["agent_checkpoint"] == interrupted
        previous.status, previous.finished_at = TaskAttemptStatus.RETRY.value, datetime.now(timezone.utc)
        await db.commit()
        running.lease_token, running.attempt_count = uuid4(), 2
        resumed = TaskAttempt(task_id=running.id, attempt_number=2, phase="EXEC", data={}, status="CLAIMED",
                              worker_id="synthetic-renewed", lease_token=running.lease_token)
        db.add(resumed)
        await db.commit()
        request = await facade.build_run_request(running)
        assert request.run_id == original.run_id and request.attempt_id == resumed.id and request.driver_code == "internal"
        no_read = AsyncMock(side_effect=AssertionError("An already received read must never run again"))
        monkeypatch.setattr(task_mcp, "get_task", no_read)
        if scenario == "right_reassigned":
            right.agent_id = outsider.id
        if scenario == "service_revoked":
            connection = await db.scalar(select(Connection.id).join(ServiceModel).where(
                Connection.agent_id == agent.id, ServiceModel.code == "task",
            ))
            await set_connection_function_state(connection, "task_get", "ask")
        if scenario == "expired":
            running.lease_expires_at = datetime.now(timezone.utc) - timedelta(seconds=1)
        await db.commit()
        if scenario == "complete":
            delivered = await facade.run(request)
            assert delivered.success and delivered.result == answer and delivered.tools_used == ["task_get", "task_get"]
            assert delivered.usage.requests == count and delivered.usage.tool_calls == 2
            assert [message for message in delivered.messages if message.type == "tool"] == trace
            await db.refresh(running)
            await db.refresh(resumed, attribute_names=["data"])
            checkpoint = running.data[facade.RUN_CHECKPOINT_DATA_KEY]
            assert resumed.data["agent_checkpoint"] == checkpoint and checkpoint["status"] == "completed"
            assert checkpoint["data"]["message_history"] == history and checkpoint["data"]["effects"] == interrupted["data"]["effects"]
            source = checkpoint["data"]["legacy_completed_exchange"]
            assert source["source_attempt_id"] == str(previous.id) and source["provider_response_id"] == terminal
            assert [(item["operation_id"], item["saved_id"]) for item in source["task_read"]] == list(zip(
                operations, [str(left.id), str(right.id)], strict=True,
            ))
            assert [item["first_provider_response_id"] for item in source["task_read"]] == read_exchanges
            reloaded = await facade.build_run_request(running)
            assert (await facade.run(reloaded)).result == answer
            right.agent_id = outsider.id
            await db.commit()
            with pytest.raises(HarnessCheckpointError, match="no longer authorized"):
                await facade.run(reloaded)
        else:
            expected = "no longer authorized" if scenario in {"right_reassigned", "service_revoked"} else "cannot be verified"
            with pytest.raises(HarnessCheckpointError, match=expected):
                await facade.run(request)
            await db.refresh(running)
            assert running.data[facade.RUN_CHECKPOINT_DATA_KEY] == interrupted
        for index, (key, wire_request, raw) in enumerate(submitted):
            if index == stop_at:
                continue
            _, replay = await read_completed_protocol_stream(key, wire_request)
            assert [chunk async for chunk in replay] == raw
        paid = (await db.scalars(select(LLMCall).where(LLMCall.task_id == running.id))).all()
        assert len(provider_calls) == len(paid) == count
        assert all(call.task_attempt_id == previous.id and call.status == "completed" for call in paid)
        if scenario == "complete":
            assert len({call.cost for call in paid}) == count
            assert delivered.cost == pytest.approx(sum(call.cost for call in paid))
            assert delivered.usage.input_tokens == sum(call.input_tokens for call in paid)
            assert delivered.usage.output_tokens == sum(call.output_tokens for call in paid)
        no_read.assert_not_awaited()
    finally:
        await runner.cleanup()
