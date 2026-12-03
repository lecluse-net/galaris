"""Reconcile the archived v4 Task journal and its two original Responses calls."""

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
from app.agent.contracts import AgentRunCheckpoint, AgentRunContext, ExecutionResult, ResolvedModel
from app.agent.models import Agent, Title
from app.connection import Connection
from app.connection.facade import set_connection_function_state
from app.harness.checkpoint import HarnessRunCheckpoint, _signature
from app.llm.contracts import ProtocolInferenceRequest
from app.llm.models import LLMCall, LLMCallEvent, LLMInference
from app.llm.protocol_inference import protocol_response
from app.llm.provider_models import LLM, LLMProvider
from app.services import ServiceModel, execute_native_mcp_tool, sync_integrated_service_connections
from app.task import mcp as task_mcp
from app.task.models import Task, TaskAttempt, TaskAttemptStatus, TaskStatus
from core.user import UserModel
from core.util import get_encryption_service
from tests.conftest import responses_sse


@pytest.mark.asyncio
@pytest.mark.parametrize("case", [
    "complete", "target_revoked", "service_revoked", "wrong_attempt", "explicit_attempt_in_old_request",
    "wrong_policy", "truncated_first", "foreign_header", "changed_observed_result", "foreign_requester",
])
async def test_restore_completed_v4_task_read_from_its_physical_attempt(
    inference_db, monkeypatch, unused_tcp_port, responses_sse, case,
):
    db = inference_db
    unique = uuid4().hex
    provider = await db.scalar(select(LLMProvider).where(LLMProvider.catalog_code == "openai-api"))
    if provider is None:
        provider = LLMProvider(name="Synthetic v4 Responses", catalog_code="openai-api")
    provider.base_url = f"http://127.0.0.1:{unused_tcp_port}/v1"
    provider.api_key = get_encryption_service().encrypt("synthetic-v4-tool")
    provider.is_active = True
    model = LLM(provider=provider, code=f"v4-canonical-{unique}", llm_name="gpt-4.1",
                label="Synthetic v4 Responses", cost_per_input_token=1, cost_per_output_token=2)
    user = UserModel(email=f"v4-{unique}@example.test", hashed_password="unused")
    title = Title(label="Synthetic v4 reader", gender="F")
    db.add_all([model, user, title])
    await db.flush()
    agent = Agent(code=f"v4-{unique}", first_name="Synthetic", last_name="Reader",
                  title_id=title.id, agent_driver="internal", user_id=user.id)
    other = Agent(code=f"v4-other-{unique}", first_name="Synthetic", last_name="Other", title_id=title.id)
    db.add_all([agent, other])
    await db.flush()
    await sync_integrated_service_connections(agent.id)
    now = datetime.now(timezone.utc)
    prompt, answer = "Read the fictional historic Task.", "The fictional historic Task had completed."
    running = Task(label="Synthetic v4 resume", objective=f"<p>{prompt}</p>", status=TaskStatus.EXEC,
                   agent=agent, requester_user_id=user.id, data={}, attempt_count=1,
                   lease_token=uuid4(), lease_expires_at=now + timedelta(minutes=5))
    target = Task(label="Synthetic observation", objective="<p>Archive testing only.</p>", status=TaskStatus.SUCCESS,
                  agent=agent, requester_user_id=user.id, data={})
    db.add_all([running, target])
    await db.flush()
    old_attempt = TaskAttempt(task_id=running.id, attempt_number=1, phase="EXEC", data={},
                              status="CLAIMED", worker_id="synthetic-v4", lease_token=running.lease_token)
    db.add(old_attempt)
    await db.commit()
    monkeypatch.setattr(facade, "resolve_execution_model", AsyncMock(return_value=ResolvedModel(
        id=model.id, code=model.code, model_name=model.llm_name, label=model.label, requested_effort="standard",
    )))
    monkeypatch.setattr(facade, "_build_task_run_context", AsyncMock(return_value=AgentRunContext()))
    monkeypatch.setattr(executor_service, "executor_instructions", AsyncMock(return_value=""))
    original = await facade.build_run_request(running)
    assert original.attempt_id == old_attempt.id and original.save_checkpoint is not None
    await HarnessRunCheckpoint(original, result_factory=lambda: ExecutionResult(prompt=prompt)).begin_run()
    uri, operation, sdk_run = f"galaris://task/{target.id}", str(uuid4()), str(uuid4())
    arguments = {"task_id": uri}
    encoded = json.dumps(arguments, separators=(",", ":"))
    first, final, call_id, item_id = "resp_v4_read", "resp_v4_terminal", "call_v4_read", "fc_v4_read"
    tool = {"type": "function_call", "call_id": call_id, "id": item_id,
            "name": "task_get", "arguments": encoded, "status": "completed"}
    posts = []

    async def generation(incoming):
        body = await incoming.json()
        posts.append(body)
        assert incoming.headers["Authorization"] == "Bearer synthetic-v4-tool"
        assert body["model"] == model.llm_name and body["store"] is False
        index = len(posts) - 1
        assert index < 2
        item = tool if index == 0 else {"type": "message", "id": "msg_v4_answer", "role": "assistant", "status": "completed",
            "content": [{"type": "output_text", "annotations": [], "text": answer}]}
        return web.Response(text=responses_sse({
            "id": final if index else first, "object": "response", "model": model.llm_name,
            "status": "completed", "created_at": 1, "output": [item],
            "usage": {"input_tokens": 9 + index, "output_tokens": 4 + 2 * index, "total_tokens": 13 + 3 * index},
        }, empty_terminal=True), content_type="text/event-stream")

    body = {"model": model.llm_name, "stream": True, "store": False, "parallel_tool_calls": False,
            "tool_choice": "auto", "input": [{"role": "user", "content": prompt}], "tools": [{
                "type": "function", "name": "task_get", "description": None, "strict": True,
                "parameters": {"type": "object", "additionalProperties": False, "required": ["task_id"],
                               "properties": {"task_id": {"type": "string"}}},
            }]}
    keys = []

    async def submit(payload):
        key = uuid4()
        # Current gateway still owns the genuine physical attempt. The
        # historical request JSON is restored below without changing that row.
        request = ProtocolInferenceRequest(
            llm_id=model.id, agent_id=agent.id, task_id=running.id, task_attempt_id=old_attempt.id,
            agent_run_id=original.run_id, purpose="agent.exec", prompt=prompt, protocol="responses",
            sdk_request=True, allow_profile_fallback=False, profile_fallback_resolved=True, body=payload,
        )
        response = await protocol_response(request, inference_id=key)
        assert isinstance(response, StreamingResponse)
        assert b"response.completed" in b"".join([data async for data in response.body_iterator])
        keys.append(key)

    app = web.Application()
    app.router.add_post("/v1/responses", generation)
    runner = web.AppRunner(app)
    await runner.setup()
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        async with asyncio.timeout(30):
            await submit(body)
            stamp = datetime.now(timezone.utc).isoformat()
            observation = await execute_native_mcp_tool(
                agent.id, runtime="internal", task_id=running.id, tool_name="task_get", arguments=arguments,
                enabled_read_only=True,
            )
            assert observation["resource_uri"] == uri and observation["id"] == str(target.id)
            effect = {
                "id": operation, "operation_id": operation, "recovery_scope": None, "tool_name": "task_get", "tool_call_id": call_id,
                "started_at": stamp, "finished_at": datetime.now(timezone.utc).isoformat(),
                "response_ref": json.dumps([sdk_run, stamp, first]), "arguments": arguments,
                "signature": _signature("task_get", arguments), "status": "completed", "outcome": "returned",
                "policy_version": 5 if case == "wrong_policy" else 4, "effect_policy": "read",
                "concurrency_policy": "safe", "result": observation,
            }
            archived = [
                {"kind": "request", "parts": [{"part_kind": "user-prompt", "content": prompt}]},
                {"kind": "response", "run_id": sdk_run, "timestamp": stamp, "provider_response_id": first, "parts": [
                    {"part_kind": "tool-call", "tool_name": "task_get", "tool_call_id": call_id, "id": item_id, "args": encoded},
                ]},
                {"kind": "request", "parts": [{"part_kind": "tool-return", "tool_name": "task_get", "tool_call_id": call_id,
                                               "outcome": "success", "content": observation}]},
            ]
            await original.save_checkpoint(AgentRunCheckpoint(
                driver_code="internal", runtime_run_id=str(original.run_id), status="running",
                result=ExecutionResult(prompt=prompt, tools_used=["task_get"]),
                data={"version": 4, "execution_strategy": "direct", "resume_safe": True, "resume_reconcilable": False,
                      "message_history": archived, "effects": [effect]},
            ))
            await submit({**body, "input": [*body["input"], {k: v for k, v in tool.items() if k != "status"}, {
                "type": "function_call_output", "call_id": call_id,
                "output": json.dumps(observation, separators=(",", ":"), ensure_ascii=False),
            }]})

        calls = (await db.scalars(select(LLMCall).where(
            LLMCall.task_id == running.id,
        ).order_by(LLMCall.started_at))).all()
        assert len(calls) == 2 and all(call.task_attempt_id == old_attempt.id for call in calls)
        # The old non-subscription provider rows attached the Task attempt,
        # but did not yet copy its human requester to physical calls.
        for call in calls:
            assert call.requester_user_id == user.id
            call.requester_user_id = None
        if case == "foreign_requester":
            stranger = UserModel(email=f"v4-stranger-{unique}@example.test", hashed_password="unused")
            db.add(stranger)
            await db.flush()
            calls[0].requester_user_id = stranger.id
        for index, key in enumerate(keys):
            inference = await db.get(LLMInference, key)
            assert inference is not None and inference.request["task_attempt_id"] == str(old_attempt.id)
            inference.request = {k: v for k, v in inference.request.items() if k != "task_attempt_id"}
            if case == "explicit_attempt_in_old_request" and index == 0:
                inference.request = {**inference.request, "task_attempt_id": str(uuid4())}
        if case in {"truncated_first", "foreign_header"}:
            phase = "headers" if case == "foreign_header" else "chunk"
            frame = await db.scalar(select(LLMCallEvent).where(
                LLMCallEvent.call_id == calls[0].id, LLMCallEvent.payload["kind"].astext == "wire",
                LLMCallEvent.payload["wire"]["phase"].astext == phase,
            ).order_by(LLMCallEvent.inference_sequence.desc()).limit(1))
            assert frame is not None
            wire = frame.payload["wire"]
            if phase == "chunk":
                assert b"response.completed" in b64decode(wire["data"])
                await db.delete(frame)
            else:
                assert wire["headers"]["x-galaris-llm-call-id"] == str(calls[0].id)
                frame.payload = {**frame.payload, "wire": {**wire, "headers": {
                    **wire["headers"], "x-galaris-llm-call-id": str(uuid4()),
                }}}
        if case == "changed_observed_result":
            [read] = calls[0].tool_calls
            assert read["status"] == "completed"
            calls[0].tool_calls = [{**read, "result": json.dumps({**observation, "status": "ERROR"})}]

        await db.refresh(running)
        await db.refresh(old_attempt, attribute_names=["data"])
        checkpoint = running.data[facade.RUN_CHECKPOINT_DATA_KEY]
        assert old_attempt.data["agent_checkpoint"] == checkpoint
        # Before the profile tier existed, this identity recorded only the
        # requested standard effort and the exact selected model/driver.
        identity = {k: v for k, v in old_attempt.data["agent_run"].items() if k != "executor_profile_effort"}
        old_attempt.data = {**old_attempt.data, "agent_run": identity}
        running.data = {**running.data, facade.RUN_IDENTITY_DATA_KEY: identity}
        old_attempt.status, old_attempt.finished_at = TaskAttemptStatus.RETRY.value, datetime.now(timezone.utc)
        await db.commit()
        running.lease_token, running.attempt_count = uuid4(), 2
        renewed = TaskAttempt(task_id=running.id, attempt_number=2, phase="EXEC", data={}, status="CLAIMED",
                              worker_id="synthetic-v4-resume", lease_token=running.lease_token)
        db.add(renewed)
        await db.commit()
        resumed = await facade.build_run_request(running)
        assert resumed.run_id == original.run_id and resumed.attempt_id == renewed.id and resumed.driver_code == "internal"
        if case == "wrong_attempt":
            calls[0].task_attempt_id = renewed.id
        if case == "target_revoked":
            target.agent_id = other.id
        if case == "service_revoked":
            connection = await db.scalar(select(Connection.id).join(ServiceModel).where(
                Connection.agent_id == agent.id, ServiceModel.code == "task",
            ))
            await set_connection_function_state(connection, "task_get", "ask")
        await db.commit()
        no_read = AsyncMock(side_effect=AssertionError("Do not read the target Task again"))
        monkeypatch.setattr(task_mcp, "get_task", no_read)
        if find_spec("pydantic_ai") is not None:
            # With SDK installed, detect the old fallback without allowing it
            # to start a provider request or duplicate the already run read.
            from app.harness import executor

            async def no_legacy_stream(request):
                raise HarnessCheckpointError("Legacy SDK fallback would run")
                yield  # pragma: no cover

            monkeypatch.setattr(executor, "stream", no_legacy_stream)

        if case == "complete":
            delivered = await facade.run(resumed)
            assert delivered.success and delivered.result == answer and delivered.tools_used == ["task_get"]
            assert delivered.usage.requests == 2 and delivered.usage.tool_calls == 1
            assert delivered.cost == pytest.approx(sum(call.cost for call in calls))
            await db.refresh(running)
            await db.refresh(renewed, attribute_names=["data"])
            completed = running.data[facade.RUN_CHECKPOINT_DATA_KEY]
            assert completed == renewed.data["agent_checkpoint"]
            assert completed["status"] == "completed" and completed["data"]["version"] == 4
            assert completed["data"]["message_history"] == archived and completed["data"]["effects"] == [effect]
            source = completed["data"]["legacy_completed_exchange"]
            assert source["source_attempt_id"] == str(old_attempt.id) and source["provider_response_id"] == final
            assert source["task_read"]["operation_id"] == operation
            reloaded = await facade.build_run_request(running)
            assert (await facade.run(reloaded)).result == answer
            target.agent_id = other.id
            await db.commit()
            with pytest.raises(HarnessCheckpointError, match="no longer authorized"):
                await facade.run(reloaded)
        else:
            denied = "no longer authorized" if case.endswith("revoked") else "cannot be verified"
            with pytest.raises(HarnessCheckpointError, match=denied):
                await facade.run(resumed)
            await db.refresh(running)
            assert running.data[facade.RUN_CHECKPOINT_DATA_KEY] == checkpoint
        observed_calls = (await db.scalars(select(LLMCall.id).where(LLMCall.task_id == running.id))).all()
        assert len(posts) == len(observed_calls) == 2 and set(observed_calls) == {call.id for call in calls}
        no_read.assert_not_awaited()
    finally:
        await runner.cleanup()
