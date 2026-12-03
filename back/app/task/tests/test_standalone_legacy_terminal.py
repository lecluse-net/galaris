"""Deliver an observed historic terminal without loading the historic Task driver."""

import asyncio
from copy import deepcopy
from datetime import datetime, timedelta, timezone
import json
from unittest.mock import AsyncMock
from uuid import uuid4

import pytest
from aiohttp import web
from fastapi.responses import StreamingResponse
from sqlalchemy import delete, select

from app.agent import Agent, executor_service, facade
from app.agent.contracts import AIMessage, AgentRunContext, ExecutionResult, ResolvedModel, TaskMessage
from app.agent.execution_scope import admitted_scope
from app.connection import Connection
from app.connection.facade import set_connection_function_state
from app.harness.checkpoint import HarnessRunCheckpoint
from app.llm import LLM
from app.llm.contracts import ProtocolInferenceRequest
from app.llm.models import LLMCall, LLMCallEvent
from app.llm.protocol_inference import protocol_response, read_completed_protocol_stream
from app.services import ServiceModel, execute_native_mcp_tool, sync_integrated_service_connections
from app.services.contracts import ToolExecutionContext, tool_execution
from app.services.models import TaskMcpReceipt
from app.task import mcp as task_mcp
from app.task.models import Task, TaskAttempt, TaskStatus
from app.task.tests.test_standalone_task_scheduler import scheduler
from app.task.tests.test_standalone_task_worker import configure_agent, expect, launch
from core.authorize import Assignment
from core.i18n import render_prompt, t
from tests.conftest import responses_sse


@pytest.mark.asyncio
@pytest.mark.parametrize("case", [
    "lost_ack", "scheduler_scan", "copy_mismatch", "result_diverges", "trace_diverges",
    "revoked", "amended", "task_history", "live", "truncated",
    "read_lost_ack", "read_scan", "read_object_revoked", "read_service_revoked", "read_requester_revoked",
    "read_return_changed", "read_trace_changed", "read_preflight_changed",
])
async def test_standalone_settles_exact_historical_terminal(
    committed_database, inference_db, monkeypatch, unused_tcp_port, responses_sse, case,
):
    db = inference_db
    principal = await configure_agent(committed_database, unused_tcp_port)
    model = await db.get(LLM, principal.model)
    agent = await db.get(Agent, principal.agent)
    assert model is not None and agent is not None
    await db.refresh(agent, attribute_names=["title"])
    read_case = case.startswith("read_")
    if read_case:
        await sync_integrated_service_connections(agent.id)
        await db.commit()
    objective = "<p>Predict the fictional harbour weather.</p>"
    prompt = "Predict the fictional harbour weather."
    answer = "The fictional harbour will be sunny."
    run_response = "resp_synthetic_historic_terminal"
    first_response = "resp_synthetic_historic_read"
    target_id = uuid4()
    arguments = {"task_id": f"galaris://task/{target_id}"}
    operation_id = uuid4()
    operation = str(operation_id)
    call_id, item_id = "call_synthetic_historical_read", "fc_synthetic_historical_read"
    first_call = {"type": "function_call", "name": "task_get", "arguments": json.dumps(arguments), "call_id": call_id}
    sent = []

    async def generation(incoming: web.Request) -> web.Response:
        sent.append(await incoming.json())
        assert incoming.headers["Authorization"] == "Bearer synthetic-standalone-key"
        assert sent[-1]["model"] == model.llm_name
        assert len(sent) <= (2 if read_case else 1)
        reading = read_case and len(sent) == 1
        output = ([{**first_call, "id": item_id, "status": "completed"}] if reading else [{
            "type": "message", "id": "msg_synthetic_terminal", "role": "assistant", "status": "completed",
            "content": [{"type": "output_text", "annotations": [], "text": answer}],
        }])
        return web.Response(text=responses_sse({
            "id": first_response if reading else run_response, "object": "response", "model": model.llm_name,
            "status": "completed", "created_at": 1,
            "output": output,
            "usage": {"input_tokens": 12, "output_tokens": 3, "total_tokens": 15},
        }, empty_terminal=True), content_type="text/event-stream")

    host = web.Application()
    host.router.add_post("/v1/responses", generation)
    runner = web.AppRunner(host)
    await runner.setup()
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        task_id, lease, now = uuid4(), uuid4(), datetime.now(timezone.utc)
        task = Task(
            id=task_id, label="Historical terminal", objective=objective, status=TaskStatus.EXEC,
            ai=True, agent=agent, requester_user_id=principal.owner,
            created_by=principal.owner, attempt_count=1, lease_owner="synthetic-python-scheduler",
            lease_token=lease, lease_expires_at=now + timedelta(minutes=5),
            data={"execution_scope": admitted_scope(task_id, objective).model_dump(mode="json")},
        )
        attempt = TaskAttempt(task_id=task_id, attempt_number=1, phase="EXEC", status="CLAIMED",
                              worker_id=task.lease_owner, lease_token=lease, data={"base_cost": 0.0})
        db.add(task)
        target = None
        if read_case:
            target = Task(id=target_id, label="Historical target", objective="<p>Synthetic original contents.</p>",
                          status=TaskStatus.SUCCESS, agent=agent, requester_user_id=principal.owner,
                          created_by=principal.owner, ai=True)
            db.add(target)
        await db.flush()
        db.add(attempt)
        await db.commit()
        monkeypatch.setattr(facade, "resolve_execution_model", AsyncMock(return_value=ResolvedModel(
            id=model.id, code=model.code, model_name=model.llm_name, label=model.label, requested_effort="standard",
        )))
        monkeypatch.setattr(facade, "_build_task_run_context", AsyncMock(return_value=AgentRunContext()))
        monkeypatch.setattr(executor_service, "executor_instructions", AsyncMock(return_value=""))
        request = await facade.build_run_request(task)
        assert request.driver_code == "internal" and request.attempt_id == attempt.id and request.save_checkpoint
        history = HarnessRunCheckpoint(request, result_factory=lambda: ExecutionResult(prompt=prompt))
        await history.begin_run()

        initial = [{"role": "user", "content": prompt}]
        body = {"input": initial, "model": model.code, "stream": True, "store": False}
        submitted = []

        async def submit(payload):
            provider_request = ProtocolInferenceRequest(
                llm_id=model.id, agent_id=principal.agent, task_id=task_id, task_attempt_id=attempt.id,
                agent_run_id=request.run_id, purpose="agent.exec", prompt=prompt, protocol="responses",
                sdk_request=True, allow_profile_fallback=False, profile_fallback_resolved=True, body=payload,
            )
            key = uuid4()
            async with asyncio.timeout(30):
                stream = await protocol_response(provider_request, inference_id=key)
                assert isinstance(stream, StreamingResponse)
                assert b"response.completed" in b"".join([part async for part in stream.body_iterator])
                observed, replay = await read_completed_protocol_stream(key, provider_request)
                retained = b"".join([part async for part in replay])
            submitted.append((key, provider_request, retained))
            return observed

        if read_case:
            body["tools"] = [{"type": "function", "name": "task_get", "description": "Read the authorized Task.",
                              "parameters": {"type": "object", "properties": {"task_id": {"type": "string"}}}}]
            body["tool_choice"] = "auto"
            first = await submit(body)
            execution = ToolExecutionContext(operation_id, "task_get")
            with tool_execution(execution):
                value = await execute_native_mcp_tool(
                    principal.agent, runtime="internal", task_id=task_id, tool_name="task_get",
                    arguments=arguments, enabled_read_only=True,
                )
            assert execution.outcome == "returned"
            assert isinstance(value, dict) and value["id"] == str(target_id) and value["resource_uri"] == arguments["task_id"]
            serialized = json.dumps(value, separators=(",", ":"), ensure_ascii=False)
            # The SDK keeps the structured MCP return and writes the prefix
            # through the adjacent ToolReturnPart. finish_run leaves it intact.
            stamp = now.isoformat()
            history.history = [
                {"kind": "request", "parts": [{"part_kind": "user-prompt", "content": prompt}]},
                {"kind": "response", "run_id": "sdk-synthetic", "timestamp": stamp, "provider_response_id": first_response,
                 "provider_details": {"retain": ["synthetic", "+/opaque="]}, "parts": [{
                     "part_kind": "tool-call", "tool_name": "task_get", "tool_call_id": call_id,
                     "id": item_id, "args": first_call["arguments"],
                 }]},
                {"kind": "request", "parts": [{"part_kind": "tool-return", "tool_name": "task_get",
                    "tool_call_id": call_id, "outcome": "success", "content": value}]},
            ]
            history.effects = [{
                "id": operation, "operation_id": operation, "tool_name": "task_get", "tool_call_id": call_id,
                "started_at": stamp, "finished_at": datetime.now(timezone.utc).isoformat(),
                "response_ref": json.dumps(["sdk-synthetic", stamp, first_response]), "arguments": arguments,
                "status": "completed", "outcome": "returned", "result": value, "policy_version": 5,
                "effect_policy": "read", "concurrency_policy": "safe",
            }]
            body = {**body, "input": [*initial, first_call, {
                "type": "function_call_output", "call_id": call_id,
                "output": serialized if case != "read_return_changed" else json.dumps({**value, "label": "Synthetic forged view"}),
            }]}
        result = await submit(body)
        assert result.result == answer and result.cost > 0
        terminal = ExecutionResult.model_validate(result.model_dump())
        if read_case:
            visible_keys = {"uri", "source_uri", "operation", "state", "status", "outcome", "exit_code", "run_id"}
            bounded = {key: value[key] for key in visible_keys if key in value
                       and isinstance(value[key], (str, int, float, bool, type(None)))}
            if case == "read_trace_changed":
                bounded["status"] = "Synthetic forged trace status"
            terminal.messages.insert(0, AIMessage(
                type="tool", tool_name="task_get", tool_arguments=arguments, tool_call_external_id=call_id,
                tool_result=bounded, content=render_prompt(
                    t("agent_runtime.tool_called_with_result", "en"), tool_name="task_get", result=str(value)[:500],
                ), stream_mode="snapshot", stream_id=f"tool:{uuid4().hex}",
            ))
            terminal.tools_used = ["task_get"]
            terminal.usage = first.usage.merged(terminal.usage)
            terminal.usage.tool_calls = 1
            terminal.cost += first.cost
            assert not (await db.scalars(select(TaskMcpReceipt).where(TaskMcpReceipt.task_id == task_id))).all()
        terminal.reconcile_terminal_text(answer)
        inference_id = submitted[-1][0]
        await history.finish_run(terminal)
        await db.refresh(task)
        await db.refresh(attempt)
        assert task.status == TaskStatus.EXEC and task.cost == 0
        saved = deepcopy(task.data[facade.RUN_CHECKPOINT_DATA_KEY])
        assert attempt.data["agent_checkpoint"] == saved and task.execution_result == saved["result"]
        assert saved["status"] == "completed"
        assert saved["data"]["effects"] == history.effects and saved["data"]["message_history"] == history.history
        expected_calls = 2 if read_case else 1
        assert len(sent) == expected_calls
        read_again = AsyncMock(side_effect=AssertionError("Must not reload target content"))
        if target is not None:
            preflights = deepcopy(attempt.data["scope_preflights"])
            assert len(preflights) == 2 and all(entry["operation_id"] == operation and entry["tool_name"] == "task_get"
                                               for entry in preflights)
            if case == "read_preflight_changed":
                preflights[0]["operation_id"] = str(uuid4())
                attempt.data = {**attempt.data, "scope_preflights": preflights}
            target.objective = "<p>Synthetic edited contents not seen by the earlier provider.</p>"
            monkeypatch.setattr(task_mcp, "get_task", read_again)
            if case == "read_object_revoked":
                target.deleted_at = datetime.now(timezone.utc)
            if case == "read_service_revoked":
                connection = await db.scalar(select(Connection.id).join(ServiceModel).where(
                    Connection.agent_id == principal.agent, ServiceModel.code == "task",
                ))
                assert connection is not None
                await set_connection_function_state(connection, "task_get", "ask")
        if case != "live":
            task.lease_expires_at = now - timedelta(seconds=1)
        if case == "copy_mismatch":
            different = deepcopy(saved)
            different["result"]["result"] = "Divergent synthetic archive."
            attempt.data = {**attempt.data, "agent_checkpoint": different}
        if case in {"result_diverges", "trace_diverges"}:
            wrong = "Agreement among stored copies does not prove a provider result."
            assert len(saved["result"]["messages"]) == 1
            saved["result"]["messages"][0]["content"] = wrong
            if case == "result_diverges":
                saved["result"]["result"] = wrong
            task.data = {**task.data, facade.RUN_CHECKPOINT_DATA_KEY: saved}
            task.execution_result = saved["result"]
            attempt.data = {**attempt.data, "agent_checkpoint": saved}
        if case in {"revoked", "read_requester_revoked"}:
            await db.execute(delete(Assignment).where(Assignment.user_id == principal.owner))
        if case == "amended":
            task.objective = "<p>Predict a different fictional report.</p>"
        if case == "task_history":
            task.messages = [TaskMessage(text="Synthetic external conversation history.")]
        if case == "truncated":
            event = await db.scalar(select(LLMCallEvent).where(
                LLMCallEvent.inference_id == inference_id, LLMCallEvent.payload["kind"].astext == "wire",
            ).order_by(LLMCallEvent.inference_sequence.desc()).limit(1))
            assert event is not None
            await db.delete(event)
        await db.commit()
        attempt_before = deepcopy(attempt.data)

        if case in {"lost_ack", "read_lost_ack"}:
            # Discard the first worker's reply, then restart with the same Task ID.
            worker = await launch(task_id)
            async with asyncio.timeout(12):
                _, error = await worker.communicate()
            if worker.returncode != 0:
                physical = (await db.scalars(select(LLMCall).where(LLMCall.task_id == task_id))).all()
                pytest.fail(
                    f"Worker did not settle the confirmed terminal ({worker.returncode}): {error!r}; "
                    f"task keys={sorted(task.data)}, attempt keys={sorted(attempt.data)}, "
                    f"input objective profile={task.objective_media_type}, "
                    f"result usage={saved['result']['usage']}, terminal message count={len(saved['result']['messages'])}, "
                    f"checkpoint cost={saved['result']['cost']}, ledger cost={sum(call.cost for call in physical)}"
                )
            await expect(await launch(task_id), "immutable")
        elif case in {"scheduler_scan", "read_scan"}:
            async with scheduler():
                async with asyncio.timeout(12):
                    while True:
                        async with committed_database() as observer:
                            if await observer.scalar(select(Task.status).where(Task.id == task_id)) == TaskStatus.SUCCESS:
                                break
                        await asyncio.sleep(.02)
        else:
            await expect(await launch(task_id), "ineligible", 3)
        await db.refresh(task)
        await db.refresh(attempt)
        assert (await db.scalars(select(TaskAttempt.id).where(TaskAttempt.task_id == task_id))).all() == [attempt.id]
        assert task.attempt_count == 1 and attempt.lease_token == lease
        assert attempt.worker_id == "synthetic-python-scheduler"
        assert task.data[facade.RUN_CHECKPOINT_DATA_KEY] == saved and attempt.data["agent_checkpoint"] == attempt_before["agent_checkpoint"]
        assert task.data[facade.RUN_IDENTITY_DATA_KEY]["request_run_id"] == str(request.run_id)
        assert task.data[facade.RUN_IDENTITY_DATA_KEY]["driver_code"] == "internal"
        read_again.assert_not_awaited()
        assert len(sent) == expected_calls
        calls = (await db.scalars(select(LLMCall).where(LLMCall.task_id == task_id))).all()
        assert len(calls) == expected_calls and all(call.task_attempt_id == attempt.id and call.status == "completed" for call in calls)
        if case in {"lost_ack", "scheduler_scan", "read_lost_ack", "read_scan"}:
            assert task.status == TaskStatus.SUCCESS and attempt.status == "SUCCESS"
            assert task.cost == pytest.approx(terminal.cost) and attempt.cost == pytest.approx(terminal.cost)
            assert task.execution_result == saved["result"] and task.lease_token is None
            assert attempt.finished_at is not None
            receipt = attempt.data["standalone_legacy_terminal"]
            final_call = next(call for call in calls if call.upstream_request_id == run_response)
            assert receipt["inference_id"] == str(inference_id) and receipt["call_id"] == str(final_call.id)
            assert receipt["provider_response_id"] == run_response and receipt["run_id"] == str(request.run_id)
            if read_case:
                assert receipt["task_read"]["saved_id"] == str(target_id) and receipt["task_read"]["operation_id"] == operation
        else:
            assert task.status == TaskStatus.EXEC and attempt.status == "CLAIMED" and attempt.finished_at is None
            assert task.cost == 0 and task.lease_token == lease
            assert task.execution_result == saved["result"] and attempt.data == attempt_before
        if case != "truncated":
            for key, provider_request, retained in submitted:
                _, replay = await read_completed_protocol_stream(key, provider_request)
                assert b"".join([part async for part in replay]) == retained
    finally:
        await runner.cleanup()
