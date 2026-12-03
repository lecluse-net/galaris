"""Settle a v4 post-read checkpoint directly with the native Task worker."""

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
from app.agent.contracts import AgentRunCheckpoint, AgentRunContext, ExecutionResult, ResolvedModel
from app.connection import Connection
from app.connection.facade import set_connection_function_state
from app.harness.checkpoint import _signature
from app.llm import LLM
from app.llm.contracts import ProtocolInferenceRequest
from app.llm.models import LLMCall, LLMCallEvent, LLMInference
from app.llm.protocol_inference import protocol_response
from app.services import ServiceModel, execute_native_mcp_tool, sync_integrated_service_connections
from app.task import mcp as task_mcp
from app.task.models import Task, TaskAttempt, TaskStatus
from app.task.tests.test_standalone_task_scheduler import scheduler
from app.task.tests.test_standalone_task_worker import configure_agent, expect, launch
from core.authorize import Assignment
from tests.conftest import responses_sse


@pytest.mark.asyncio
@pytest.mark.parametrize("case", [
    "lost_ack", "scan", "changed_copy", "live", "truncated", "target_revoked", "service_revoked", "author_revoked",
])
async def test_settle_v4_task_read_on_the_original_expired_lease(
    committed_database, inference_db, monkeypatch, unused_tcp_port, responses_sse, case,
):
    db = inference_db
    principal = await configure_agent(committed_database, unused_tcp_port)
    model, agent = await db.get(LLM, principal.model), await db.get(Agent, principal.agent)
    assert model is not None and agent is not None
    await db.refresh(agent, attribute_names=["title"])
    model.llm_name = "gpt-4.1"
    await sync_integrated_service_connections(agent.id)
    task, target = [Task(
        id=uuid4(), label=label, objective=f"<p>{prompt}</p>", status=status,
        ai=True, agent=agent, requester_user_id=principal.owner, created_by=principal.owner,
    ) for label, prompt, status in (
        ("Synthetic v4 read", "Read the fictional historic Task.", TaskStatus.EXEC),
        ("Synthetic v4 target", "The fictional observation was completed.", TaskStatus.SUCCESS),
    )]
    prompt, answer = "Read the fictional historic Task.", "The fictional historic observation was completed."
    lease, worker = uuid4(), "synthetic-v4-historic-scheduler"
    task.lease_token, task.lease_owner, task.attempt_count = lease, worker, 1
    task.lease_expires_at = datetime.now(timezone.utc) + timedelta(minutes=5)
    db.add_all([task, target])
    await db.flush()
    attempt = TaskAttempt(task_id=task.id, attempt_number=1, phase="EXEC", status="CLAIMED",
                          worker_id=worker, lease_token=lease, data={"base_cost": 0.0})
    db.add(attempt)
    await db.commit()
    monkeypatch.setattr(facade, "resolve_execution_model", AsyncMock(return_value=ResolvedModel(
        id=model.id, code=model.code, model_name=model.llm_name, label=model.label, requested_effort="standard",
    )))
    monkeypatch.setattr(facade, "_build_task_run_context", AsyncMock(return_value=AgentRunContext()))
    monkeypatch.setattr(executor_service, "executor_instructions", AsyncMock(return_value=""))
    run = await facade.build_run_request(task)
    assert run.attempt_id == attempt.id and run.save_checkpoint is not None and run.driver_code == "internal"

    uri, operation, sdk_run = f"galaris://task/{target.id}", str(uuid4()), str(uuid4())
    args = {"task_id": uri}
    first, final, call_id, item_id = "resp_v4_old_read", "resp_v4_old_final", "call_v4_read", "fc_v4_read"
    tool = {"type": "function_call", "id": item_id, "call_id": call_id, "name": "task_get",
            "arguments": json.dumps(args, separators=(",", ":"))}
    requests = []

    async def generation(incoming):
        assert incoming.headers["Authorization"] == "Bearer synthetic-standalone-key"
        body = await incoming.json()
        index = len(requests)
        requests.append(body)
        assert index < 2 and body["model"] == "gpt-4.1" and body["store"] is False
        item = {**tool, "status": "completed"} if index == 0 else {
            "type": "message", "id": "msg_v4_final", "role": "assistant", "status": "completed",
            "content": [{"type": "output_text", "annotations": [], "text": answer}],
        }
        return web.Response(text=responses_sse({
            "id": final if index else first, "object": "response", "model": "gpt-4.1",
            "status": "completed", "created_at": 1, "output": [item],
            "usage": {"input_tokens": 9 + index, "output_tokens": 4 + index, "total_tokens": 13 + 2 * index},
        }, empty_terminal=True), content_type="text/event-stream")

    app = web.Application()
    app.router.add_post("/v1/responses", generation)
    runner = web.AppRunner(app)
    await runner.setup()
    keys = []

    async def submit(body):
        key = uuid4()
        response = await protocol_response(ProtocolInferenceRequest(
            llm_id=model.id, agent_id=agent.id, task_id=task.id, task_attempt_id=attempt.id, agent_run_id=run.run_id,
            purpose="agent.exec", prompt=prompt, protocol="responses", sdk_request=True,
            allow_profile_fallback=False, profile_fallback_resolved=True, body=body,
        ), inference_id=key)
        assert isinstance(response, StreamingResponse)
        assert b"response.completed" in b"".join([part async for part in response.body_iterator])
        keys.append(key)

    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        body = {"model": "gpt-4.1", "stream": True, "store": False, "parallel_tool_calls": False,
                "tool_choice": "auto", "input": [{"role": "user", "content": prompt}], "tools": [{
                    "type": "function", "name": "task_get", "description": None, "strict": True,
                    "parameters": {"type": "object", "additionalProperties": False, "required": ["task_id"],
                                   "properties": {"task_id": {"type": "string"}}},
                }]}
        async with asyncio.timeout(30):
            await submit(body)
            stamp = datetime.now(timezone.utc).isoformat()
            value = await execute_native_mcp_tool(
                agent.id, runtime="internal", task_id=task.id, tool_name="task_get", arguments=args, enabled_read_only=True,
            )
            assert value["id"] == str(target.id) and value["resource_uri"] == uri
            archived = [
                {"kind": "request", "parts": [{"part_kind": "user-prompt", "content": prompt}]},
                {"kind": "response", "run_id": sdk_run, "timestamp": stamp, "provider_response_id": first,
                 "provider_details": {"retained": ["synthetic", "+/opaque="]}, "parts": [{
                     "part_kind": "tool-call", "tool_name": "task_get", "tool_call_id": call_id,
                     "id": item_id, "args": tool["arguments"],
                 }]},
                {"kind": "request", "parts": [{"part_kind": "tool-return", "tool_name": "task_get",
                                               "tool_call_id": call_id, "outcome": "success", "content": value}]},
            ]
            await run.save_checkpoint(AgentRunCheckpoint(
                driver_code="internal", runtime_run_id=str(run.run_id), status="running",
                result=ExecutionResult(prompt=prompt, tools_used=["task_get"]),
                data={"version": 4, "execution_strategy": "direct", "resume_safe": True, "resume_reconcilable": False,
                      "message_history": archived, "effects": [{
                          "id": operation, "operation_id": operation, "recovery_scope": None,
                          "tool_name": "task_get", "tool_call_id": call_id, "arguments": args,
                          "response_ref": json.dumps([sdk_run, stamp, first]), "signature": _signature("task_get", args),
                          "started_at": stamp, "finished_at": datetime.now(timezone.utc).isoformat(),
                          "status": "completed", "outcome": "returned", "policy_version": 4, "effect_policy": "read",
                          "concurrency_policy": "safe", "result": value,
                      }]},
            ))
            await submit({**body, "input": [*body["input"], tool, {
                "type": "function_call_output", "call_id": call_id,
                "output": json.dumps(value, separators=(",", ":"), ensure_ascii=False),
            }]})
        calls = (await db.scalars(select(LLMCall).where(LLMCall.task_id == task.id).order_by(LLMCall.started_at))).all()
        assert len(calls) == 2 and all(call.task_attempt_id == attempt.id for call in calls)
        for key, call in zip(keys, calls, strict=True):
            # Reproduce the archived transport before requester/attempt JSON
            # propagation. Its physical TaskAttempt foreign key never changes.
            call.requester_user_id = None
            row = await db.get(LLMInference, key)
            assert row.request["task_attempt_id"] == str(attempt.id)
            row.request = {k: v for k, v in row.request.items() if k != "task_attempt_id"}
        await db.refresh(task)
        await db.refresh(attempt, attribute_names=["data"])
        saved = deepcopy(task.data[facade.RUN_CHECKPOINT_DATA_KEY])
        assert attempt.data["agent_checkpoint"] == saved and task.execution_result == saved["result"]
        # v4 predated the V2 wait/result fields. Preserve this genuinely old
        # partial verbatim while settling a separate terminal projection.
        saved["result"] = {k: v for k, v in saved["result"].items() if k not in {"disposition", "authorization_requests"}}
        identity = {k: v for k, v in attempt.data["agent_run"].items()
                    if k not in {"executor_profile_effort", "call_recovery"}}
        old_task_data = {k: v for k, v in task.data.items() if k != "execution_scope"}
        old_attempt_data = {k: v for k, v in attempt.data.items() if k != "scope_preflights"}
        task.data = {**old_task_data, facade.RUN_IDENTITY_DATA_KEY: identity, facade.RUN_CHECKPOINT_DATA_KEY: saved}
        task.execution_result = saved["result"]
        attempt.data = {**old_attempt_data, "agent_run": identity, "agent_checkpoint": saved}
        assert "execution_scope" not in task.data and "scope_preflights" not in attempt.data
        if case != "live":
            task.lease_expires_at = datetime.now(timezone.utc)
        if case == "changed_copy":
            other = deepcopy(saved)
            other["data"]["message_history"][1]["provider_details"] = {}
            attempt.data = {**attempt.data, "agent_checkpoint": other}
        if case == "truncated":
            event = await db.scalar(select(LLMCallEvent).where(
                LLMCallEvent.call_id == calls[-1].id, LLMCallEvent.payload["kind"].astext == "wire",
            ).order_by(LLMCallEvent.inference_sequence.desc()).limit(1))
            assert event is not None
            await db.delete(event)
        target.objective = "<p>Synthetic newer contents, not part of the receipt.</p>"
        if case == "target_revoked":
            target.deleted_at = datetime.now(timezone.utc)
        if case == "service_revoked":
            connection = await db.scalar(select(Connection.id).join(ServiceModel).where(
                Connection.agent_id == principal.agent, ServiceModel.code == "task",
            ))
            assert connection is not None
            await set_connection_function_state(connection, "task_get", "ask")
        if case == "author_revoked":
            await db.execute(delete(Assignment).where(Assignment.user_id == principal.owner))
        await db.commit()
        attempt_before = deepcopy(attempt.data)
        no_read = AsyncMock(side_effect=AssertionError("The historical read must never run again"))
        monkeypatch.setattr(task_mcp, "get_task", no_read)
        if case == "lost_ack":
            worker = await launch(task.id)
            async with asyncio.timeout(12):
                output, error = await worker.communicate()
            assert worker.returncode == 0, (output, error)
            await expect(await launch(task.id), "immutable")
        elif case == "scan":
            async with scheduler():
                async with asyncio.timeout(12):
                    while True:
                        async with committed_database() as observer:
                            if await observer.scalar(select(Task.status).where(Task.id == task.id)) == TaskStatus.SUCCESS:
                                break
                        await asyncio.sleep(.02)
        else:
            await expect(await launch(task.id), "ineligible", 3)
        await db.refresh(task)
        await db.refresh(attempt)
        assert task.data[facade.RUN_CHECKPOINT_DATA_KEY] == saved and task.data[facade.RUN_IDENTITY_DATA_KEY] == identity
        assert attempt.data["agent_checkpoint"] == attempt_before["agent_checkpoint"]
        assert task.attempt_count == 1 and attempt.lease_token == lease
        assert (await db.scalars(select(TaskAttempt.id).where(TaskAttempt.task_id == task.id))).all() == [attempt.id]
        assert len(requests) == 2 and set((await db.scalars(select(LLMCall.id).where(LLMCall.task_id == task.id))).all()) == {
            call.id for call in calls
        }
        no_read.assert_not_awaited()
        if case in {"lost_ack", "scan"}:
            assert task.status == TaskStatus.SUCCESS and attempt.status == "SUCCESS" and task.lease_token is None
            assert task.execution_result["result"] == answer and task.execution_result["tools_used"] == ["task_get"]
            assert task.execution_result["usage"]["requests"] == 2 and task.execution_result["usage"]["tool_calls"] == 1
            assert task.cost == attempt.cost == pytest.approx(sum(call.cost for call in calls))
            receipt = attempt.data["standalone_legacy_terminal"]
            assert receipt["run_id"] == str(run.run_id) and receipt["call_id"] == str(calls[-1].id)
            assert receipt["task_read"]["first_call_id"] == str(calls[0].id)
            assert receipt["task_read"]["operation_id"] == operation and receipt["task_read"]["saved_uri"] == uri
        else:
            assert task.status == TaskStatus.EXEC and attempt.status == "CLAIMED" and task.lease_token == lease
            assert task.cost == 0 and task.execution_result == saved["result"] and attempt.data == attempt_before
    finally:
        await runner.cleanup()
