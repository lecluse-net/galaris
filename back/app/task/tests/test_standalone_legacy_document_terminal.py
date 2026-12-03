"""Reopen a legacy complete Document read without reloading any content."""

import asyncio
from copy import deepcopy
from datetime import datetime, timedelta, timezone
from hashlib import sha256
import json
from unittest.mock import AsyncMock
from uuid import uuid4

import pytest
from aiohttp import web
from fastapi.responses import StreamingResponse
from sqlalchemy import delete, select, text, update

from app.agent import Agent, Title, executor_service, facade
from app.agent.contracts import AIMessage, AgentRunContext, ExecutionResult, ResolvedModel
from app.agent.execution_scope import admitted_scope
from app.connection import Connection
from app.connection.facade import set_connection_function_state
from app.document import document_service
from app.document import facade as document_api
from app.document.facade import Document, DocumentPayload, DocumentRevision, DocumentUpdate
from app.harness.checkpoint import HarnessRunCheckpoint
from app.llm import LLM
from app.llm.contracts import ProtocolInferenceRequest
from app.llm.models import LLMCall
from app.llm.protocol_inference import protocol_response, read_completed_protocol_stream
from app.services import ServiceModel, execute_native_mcp_tool, sync_integrated_service_connections
from app.services.contracts import ToolExecutionContext, tool_execution
from app.services.models import TaskMcpReceipt
from app.task.models import Task, TaskAttempt, TaskStatus
from app.task.tests.test_standalone_task_scheduler import scheduler
from app.task.tests.test_standalone_task_worker import configure_agent, expect, launch
from core.authorize import Assignment
from core.i18n import render_prompt, t
from tests.conftest import responses_sse


@pytest.mark.asyncio
@pytest.mark.parametrize("case", [
    "lost_ack", "scan", "document_acl_revoked", "grant_race", "service_revoked", "requester_revoked",
    "archive_changed", "wire_changed", "preview_changed", "working_set_revision_changed", "working_set_delivered",
])
async def test_standalone_settles_exact_historical_document_terminal(
    committed_database, inference_db, monkeypatch, unused_tcp_port, responses_sse, case,
):
    db = inference_db
    principal = await configure_agent(committed_database, unused_tcp_port)
    model, agent = await db.get(LLM, principal.model), await db.get(Agent, principal.agent)
    assert model is not None and agent is not None
    await db.refresh(agent, attribute_names=["title"])
    await sync_integrated_service_connections(agent.id)
    owner = Agent(user_id=principal.owner, code=f"legacy-document-{uuid4().hex}", first_name="Synthetic",
                  last_name="Editor", title=Title(label="Synthetic document owner", gender="N"))
    db.add(owner)
    await db.flush()
    original_html = "<h2>Synthetic harbour</h2><p>Élan 🧪 &amp; tide report.</p>"
    document = await document_service.create_document(
        title="Synthetic observation", content=original_html, owner_agent_id=owner.id, task_id=None,
    )
    await document_service.share_document(
        document.id, owner_agent_id=owner.id, target_agent_id=agent.id, access="read", task_id=None,
    )
    prompt = "Read the archived observation and report the weather."
    objective = f"<p>{prompt}</p>"
    answer = "The fictional harbour will be sunny."
    task_id, lease, operation, now = uuid4(), uuid4(), uuid4(), datetime.now(timezone.utc)
    uri = f"document://{document.id}"
    language = "fr" if case == "scan" else "en"
    arguments = {"uri": uri} if case == "scan" else {"uri": uri, "revision": 1}
    first_response, final_response = "resp_synthetic_document_read", "resp_synthetic_document_final"
    call_id, item_id = "call_synthetic_document_read", "fc_synthetic_document_read"
    call = {"type": "function_call", "name": "file_read", "call_id": call_id, "arguments": json.dumps(arguments)}
    sent = []

    async def generation(incoming: web.Request) -> web.Response:
        sent.append(await incoming.json())
        assert incoming.headers["Authorization"] == "Bearer synthetic-standalone-key" and len(sent) <= 2
        is_read = len(sent) == 1
        output = ([{**call, "id": item_id, "status": "completed"}] if is_read else [{
            "type": "message", "id": "msg_synthetic_document_final", "role": "assistant", "status": "completed",
            "content": [{"type": "output_text", "annotations": [], "text": answer}],
        }])
        return web.Response(text=responses_sse({
            "id": first_response if is_read else final_response, "object": "response", "model": model.llm_name,
            "status": "completed", "created_at": 1, "output": output,
            "usage": {"input_tokens": 12, "output_tokens": 3, "total_tokens": 15},
        }, empty_terminal=True), content_type="text/event-stream")

    host = web.Application()
    host.router.add_post("/v1/responses", generation)
    runner = web.AppRunner(host)
    await runner.setup()
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        task = Task(
            id=task_id, label="Historical Document terminal", objective=objective, status=TaskStatus.EXEC,
            ai=True, agent=agent, requester_user_id=principal.owner, created_by=principal.owner,
            attempt_count=1, lease_owner="synthetic-document-python", lease_token=lease,
            lease_expires_at=now + timedelta(minutes=5),
            data={"execution_scope": admitted_scope(task_id, objective).model_dump(mode="json"), "language": language},
        )
        attempt = TaskAttempt(task_id=task_id, attempt_number=1, phase="EXEC", status="CLAIMED",
                              worker_id=task.lease_owner, lease_token=lease, data={"base_cost": 0.0})
        db.add(task)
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
        body = {"input": initial, "model": model.code, "stream": True, "store": False, "tool_choice": "auto",
                "tools": [{"type": "function", "name": "file_read", "description": "Read the authorized resource.",
                           "parameters": {"type": "object", "properties": {"uri": {"type": "string"},
                                                                          "revision": {"type": "integer"}}}}]}
        submitted = []

        async def submit(payload):
            provider_request = ProtocolInferenceRequest(
                llm_id=model.id, agent_id=agent.id, task_id=task_id, task_attempt_id=attempt.id,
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

        first = await submit(body)
        with tool_execution(ToolExecutionContext(operation, "file_read")):
            raw = await execute_native_mcp_tool(
                agent.id, runtime="internal", task_id=task_id, tool_name="file_read",
                arguments=arguments, enabled_read_only=True,
            )
        assert isinstance(raw, str)
        saved_read = json.loads(raw)
        assert saved_read["uri"] == uri and saved_read["revision"] == 1
        assert saved_read["content"] == original_html and saved_read.get("next_offset") is None
        assert not (await db.scalars(select(TaskMcpReceipt).where(TaskMcpReceipt.task_id == task_id))).all()
        stamp = now.isoformat()
        history.history = [
            {"kind": "request", "parts": [{"part_kind": "user-prompt", "content": prompt}]},
            {"kind": "response", "run_id": "sdk-synthetic", "timestamp": stamp, "provider_response_id": first_response,
             "provider_details": {"retain": ["synthetic", "+/opaque="]}, "parts": [{
                 "part_kind": "tool-call", "tool_name": "file_read", "tool_call_id": call_id,
                 "id": item_id, "args": call["arguments"],
             }]},
            {"kind": "request", "parts": [{
                "part_kind": "tool-return", "tool_name": "file_read", "tool_call_id": call_id,
                "outcome": "success", "content": raw,
            }]},
        ]
        history.effects = [{
            "id": str(operation), "operation_id": str(operation), "tool_name": "file_read", "tool_call_id": call_id,
            "started_at": stamp, "finished_at": datetime.now(timezone.utc).isoformat(),
            "response_ref": json.dumps(["sdk-synthetic", stamp, first_response]), "arguments": arguments,
            "status": "completed", "outcome": "returned", "result": raw, "policy_version": 5,
            "effect_policy": "read", "concurrency_policy": "safe",
        }]
        terminal_result = await submit({**body, "input": [*initial, call, {
            "type": "function_call_output", "call_id": call_id,
            "output": raw.replace("tide", "fake") if case == "wire_changed" else raw,
        }]})
        assert terminal_result.result == answer
        terminal = ExecutionResult.model_validate(terminal_result.model_dump())
        preview = render_prompt(t("agent_runtime.tool_called_with_result", language), tool_name="file_read", result=raw[:500])
        changed_preview = preview.replace("tide", "fake")
        assert changed_preview != preview
        terminal.messages.insert(0, AIMessage(
            type="tool", tool_name="file_read", tool_arguments=arguments, tool_call_external_id=call_id,
            tool_result={"uri": uri}, content=preview if case != "preview_changed" else changed_preview,
            stream_mode="snapshot", stream_id=f"tool:{uuid4().hex}",
        ))
        terminal.tools_used = ["file_read"]
        terminal.usage = first.usage.merged(terminal.usage)
        terminal.usage.tool_calls = 1
        terminal.cost += first.cost
        terminal.reconcile_terminal_text(answer)
        await history.finish_run(terminal)
        await db.refresh(task)
        await db.refresh(attempt)
        saved = deepcopy(task.data[facade.RUN_CHECKPOINT_DATA_KEY])
        assert saved["status"] == "completed" and attempt.data["agent_checkpoint"] == saved
        assert saved["data"]["effects"] == history.effects and saved["data"]["message_history"] == history.history
        assert task.execution_result == saved["result"] and task.status == TaskStatus.EXEC and task.cost == 0
        assert len(attempt.data["scope_preflights"]) == 2
        assert all(row["operation_id"] == str(operation) for row in attempt.data["scope_preflights"])
        working_set = deepcopy(task.data["working_set"])
        assert working_set["version"] == 1
        [reference] = working_set["resources"]
        assert reference["reference"] == uri and reference["revision"] == 1
        assert reference["producer_task_id"] == str(task_id)
        if case == "working_set_revision_changed":
            reference["revision"] = 2
            task.data = {**task.data, "working_set": working_set}
        if case == "working_set_delivered":
            reference["metadata"]["delivered"] = True
            task.data = {**task.data, "working_set": working_set}

        revised = await document_api.update_item(
            document.id, DocumentUpdate(expected_revision=1, payload=DocumentPayload(text="<p>Synthetic edited revision.</p>")),
            actor_agent_id=owner.id,
        )
        digest = sha256(original_html.encode()).hexdigest()
        assert revised.revision == 2 and revised.content_hash != digest
        assert await db.scalar(select(DocumentRevision.content_hash).where(
            DocumentRevision.document_id == document.id, DocumentRevision.revision == 1,
        )) == digest
        if case == "archive_changed":
            await db.execute(update(DocumentRevision).where(
                DocumentRevision.document_id == document.id, DocumentRevision.revision == 1,
            ).values(content_hash="0" * 64))
        if case == "document_acl_revoked":
            await document_service.share_document(
                document.id, owner_agent_id=owner.id, target_agent_id=agent.id, access="none", task_id=None,
            )
        if case == "requester_revoked":
            await db.execute(delete(Assignment).where(Assignment.user_id == principal.owner))
        if case == "service_revoked":
            connection = await db.scalar(select(Connection.id).join(ServiceModel).where(
                Connection.agent_id == agent.id, ServiceModel.code == "file_sharing",
            ))
            assert connection is not None
            await set_connection_function_state(connection, "file_read", "ask")
        original_count = await db.scalar(select(Document.access_count).where(Document.id == document.id))
        read_again = AsyncMock(side_effect=AssertionError("Must not reload Document content"))
        monkeypatch.setattr(document_api, "read_file_resource_text", read_again)
        monkeypatch.setattr(document_api.resource_service, "get_item", read_again)
        task.lease_expires_at = now - timedelta(seconds=1)
        await db.commit()

        if case == "lost_ack":
            process = await launch(task_id)
            async with asyncio.timeout(12):
                output, error = await process.communicate()
            assert process.returncode == 0, (output, error)
            await expect(await launch(task_id), "immutable")
        elif case == "scan":
            async with scheduler():
                async with asyncio.timeout(12):
                    while True:
                        async with committed_database() as observer:
                            if await observer.scalar(select(Task.status).where(Task.id == task_id)) == TaskStatus.SUCCESS:
                                break
                        await asyncio.sleep(.02)
        elif case == "grant_race":
            # A revocation holding the grant lock must not be bypassed using
            # its pre-commit snapshot. The closed transaction is also denied.
            async with committed_database.begin() as writer:
                withdrawn = await writer.scalar(text(
                    "DELETE FROM share_grants WHERE agent_id=:agent AND share_id="
                    "(SELECT share_id FROM documents WHERE id=:document) RETURNING agent_id",
                ), {"agent": agent.id, "document": document.id})
                assert withdrawn == agent.id
                await expect(await launch(task_id), "ineligible", 3)
            await expect(await launch(task_id), "ineligible", 3)
        else:
            await expect(await launch(task_id), "ineligible", 3)
        await db.refresh(task)
        await db.refresh(attempt)
        assert task.attempt_count == 1 and attempt.lease_token == lease
        assert task.data[facade.RUN_CHECKPOINT_DATA_KEY] == attempt.data["agent_checkpoint"] == saved
        assert task.data[facade.RUN_IDENTITY_DATA_KEY]["request_run_id"] == str(request.run_id)
        assert task.data["working_set"] == working_set
        assert task.execution_result == saved["result"]
        calls = (await db.scalars(select(LLMCall).where(LLMCall.task_id == task_id))).all()
        assert len(sent) == len(calls) == 2 and all(call.task_attempt_id == attempt.id and call.status == "completed" for call in calls)
        if case in {"lost_ack", "scan"}:
            assert task.status == TaskStatus.SUCCESS and attempt.status == "SUCCESS"
            assert task.cost == pytest.approx(terminal.cost) and attempt.cost == pytest.approx(terminal.cost)
            receipt = attempt.data["standalone_legacy_terminal"]["task_read"]
            assert receipt["saved_uri"] == uri and receipt["operation_id"] == str(operation)
            assert receipt["document_revision"] == 1 and receipt["content_sha256"] == digest
        else:
            assert task.status == TaskStatus.EXEC and attempt.status == "CLAIMED" and task.cost == 0
            assert "standalone_legacy_terminal" not in attempt.data
        for key, provider_request, retained in submitted:
            _, replay = await read_completed_protocol_stream(key, provider_request)
            assert b"".join([part async for part in replay]) == retained
        assert await db.scalar(select(Document.access_count).where(Document.id == document.id)) == original_count
        read_again.assert_not_awaited()
    finally:
        await runner.cleanup()
