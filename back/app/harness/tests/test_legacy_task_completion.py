"""Resume an interrupted internal Task on a new lease without its SDK."""

import asyncio
import json
from base64 import b64decode, b64encode
from datetime import datetime, timedelta, timezone
from hashlib import sha256
from importlib.util import find_spec
from io import BytesIO
from unittest.mock import AsyncMock
from uuid import uuid4

from aiohttp import web
from fastmcp.exceptions import ToolError
from fastapi.responses import StreamingResponse
from PIL import Image, PngImagePlugin
import pytest
from sqlalchemy import delete, select, text, update

from app import file_share
from app.agent import HarnessCheckpointError, executor_service, facade
from app.agent.contracts import AgentRunCheckpoint, AgentRunContext, ExecutionResult, ResolvedModel
from app.agent.models import Agent, Title
from app.document import document_service
from app.document import facade as document_api
from app.document.facade import Document, DocumentPayload, DocumentRevision, DocumentUpdate
from app.connection import Connection
from app.connection.facade import set_connection_function_state
from app.file_share import ResourceContext
from app.harness.checkpoint import HarnessRunCheckpoint
from app.llm.contracts import ProtocolInferenceRequest
from app.llm.models import LLMCall, LLMCallEvent, LLMInference, LLMInferenceAttempt
from app.llm.protocol_inference import protocol_response, read_completed_protocol_stream
from app.llm.provider_models import LLM, LLMProvider
from app.services import ServiceModel, execute_native_mcp_tool, sync_integrated_service_connections
from app.services.models import TaskMcpReceipt
from app.task import mcp as task_mcp
from app.task.models import Task, TaskAttempt, TaskAttemptStatus, TaskStatus
from core.native_runtime import RuntimeFeature, runtime_binary
from core.user import UserModel
from core.util import get_encryption_service
from tests import conftest as inference_fixtures


chat_completions_sse = inference_fixtures.chat_completions_sse
responses_sse = inference_fixtures.responses_sse
pytestmark = pytest.mark.skipif(
    find_spec("pydantic_ai") is not None, reason="Requires SDK-free backend qualification.",
)


def _historical_chat_wire(model, response, deltas, finish):
    chunks = [
        {"choices": [{"index": 0, "delta": delta, "finish_reason": reason}]}
        for delta, reason in [*((delta, None) for delta in deltas), ({}, finish)]
    ]
    chunks.append({"choices": [], "usage": {"prompt_tokens": 12, "completion_tokens": 3, "total_tokens": 15}})
    return "".join("data: " + json.dumps({
        "id": response, "object": "chat.completion.chunk", "created": 1, "model": model, **chunk,
    }) + "\n\n" for chunk in chunks) + "data: [DONE]\n\n"


@pytest.mark.asyncio
@pytest.mark.parametrize(("protocol", "scenario"), [
    *(("responses", case) for case in (
        "read", "composite", "object_revoked", "service_revoked", "unknown", "different_return", "opaque", "expired",
        "truncated_terminal", "document_read", "document_explicit_revision", "document_acl_revoked",
        "document_service_revoked", "document_wrong_revision", "document_wrong_content", "document_incomplete",
        "document_return_different", "document_page_after_offset", "document_page_limit", "document_page_offset_only",
        "document_page_end", "document_page_wrong_block", "document_page_wrong_cursor", "document_page_short",
        "document_page_acl_revoked", "document_page_service_revoked", "document_page_archive_corrupt",
        "document_page_archive_missing", "document_selector_unavailable",
    )),
    *(("chat", case) for case in (
        "read", "object_revoked", "service_revoked", "unknown", "different_return", "opaque", "expired",
        "truncated_first", "truncated_terminal", "different_argument", "wrong_tool", "composite", "wrong_exchange_id",
        "ledger_changed", "unexpected_item",
    )),
])
async def test_settles_recorded_v5_task_get_without_the_sdk(
    inference_db, monkeypatch, unused_tcp_port, responses_sse, protocol, scenario,
) -> None:
    db = inference_db
    provider = await db.scalar(select(LLMProvider).where(LLMProvider.catalog_code == "openai-api"))
    if provider is None:
        provider = LLMProvider(name="Synthetic read provider", catalog_code="openai-api")
    provider.base_url = f"http://127.0.0.1:{unused_tcp_port}/v1"
    provider.api_key = get_encryption_service().encrypt("synthetic-v5-read")
    provider.is_active = True
    model = LLM(provider=provider, code=f"legacy-task-read-{uuid4().hex}", llm_name="gpt-4.1", label="Synthetic read model")
    requester = UserModel(email=f"legacy-read-{uuid4().hex}@example.test", hashed_password="unused")
    db.add_all([model, requester])
    await db.flush()
    agent = Agent(code=f"legacy-read-{uuid4().hex}", first_name="Synthetic", last_name="Reader",
                  title=Title(label="Synthetic", gender="F"), agent_driver="internal", user_id=requester.id)
    db.add(agent)
    await db.flush()
    await sync_integrated_service_connections(agent.id)
    document_case = scenario.startswith("document_")
    page_case = scenario.startswith("document_page_")
    tool_name = "file_read" if document_case else "task_get"
    document = document_owner = None
    original_html = "<p>Synthetic amber sample.</p><p>Second synthetic observation.</p>"
    page_blocks = ["<h2>Synthetic amber sample</h2>", "<p>Élan 🧪.</p>",
                   "<p>Second selected synthetic observation.</p>", "<p>Last synthetic observation.</p>"]
    if scenario == "document_incomplete":
        original_html = "<p>Synthetic amber sample.</p><p>" + "Large synthetic observation. " * 900 + "End.</p>"
    if page_case:
        original_html = "".join(page_blocks)
    if document_case:
        if scenario == "document_selector_unavailable":
            document_owner = agent
        else:
            document_owner = Agent(code=f"legacy-doc-owner-{uuid4().hex}", first_name="Synthetic", last_name="Author",
                                   title=Title(label="Synthetic document author", gender="F"), user_id=requester.id)
            db.add(document_owner)
            await db.flush()
        document = await document_service.create_document(owner_agent_id=document_owner.id, title="Synthetic v5 report",
                                                         content=original_html, task_id=None)
        if document_owner.id != agent.id:
            await document_service.share_document(document.id, owner_agent_id=document_owner.id, target_agent_id=agent.id,
                                                  access="read", task_id=None)
    now = datetime.now(timezone.utc)
    prompt, answer = "Check the fictional harbor report.", "The fictional harbor report is complete."
    task = Task(label="Historical reader", objective=f"<p>{prompt}</p>", status=TaskStatus.EXEC,
                agent=agent, requester_user_id=requester.id, data={}, attempt_count=1,
                lease_token=uuid4(), lease_expires_at=now + timedelta(minutes=5))
    target = Task(label="Fictional harbor report", objective="<p>Synthetic proof.</p>", status=TaskStatus.SUCCESS,
                  agent=agent, requester_user_id=requester.id, data={})
    db.add_all([task, target])
    await db.flush()
    original = TaskAttempt(task_id=task.id, attempt_number=1, phase="EXEC", data={},
                           status="CLAIMED", worker_id="synthetic", lease_token=task.lease_token)
    db.add(original)
    await db.commit()
    if scenario == "document_selector_unavailable":
        assert document is not None
        with pytest.raises(ToolError) as rejected:
            await execute_native_mcp_tool(agent.id, runtime="internal", task_id=task.id, tool_name="file_read",
                                          arguments={"uri": f"document://{document.id}", "selector": "/section"},
                                          enabled_read_only=True)
        assert isinstance(rejected.value.__cause__, ValueError)
        assert str(rejected.value.__cause__) == "This document format does not support selected reads."
        assert not (await db.scalars(select(LLMCall).where(LLMCall.task_id == task.id))).all()
        return
    monkeypatch.setattr(facade, "resolve_execution_model", AsyncMock(return_value=ResolvedModel(
        id=model.id, code=model.code, model_name=model.llm_name, label=model.label, requested_effort="standard",
    )))
    monkeypatch.setattr(facade, "_build_task_run_context", AsyncMock(return_value=AgentRunContext()))
    monkeypatch.setattr(executor_service, "executor_instructions", AsyncMock(return_value=""))
    request = await facade.build_run_request(task)
    assert request.driver_code == "internal" and request.attempt_id == original.id and request.save_checkpoint
    await HarnessRunCheckpoint(request, result_factory=lambda: ExecutionResult(prompt=prompt)).begin_run()
    current_time = now.isoformat()
    operation = str(uuid4())
    wire_call, item = "call_synthetic_read", "fc_synthetic_read"
    archive_call = f"{wire_call}|{item}" if scenario == "composite" else wire_call
    prefix = "chatcmpl" if protocol == "chat" else "resp"
    first, terminal = f"{prefix}_synthetic_tool", f"{prefix}_synthetic_answer"
    page_start, page_end = 1, 3
    if document is None:
        arguments = {"task_id": f"galaris://task/{target.id}"}
    else:
        arguments = {"uri": f"document://{document.id}"}
        if scenario == "document_explicit_revision":
            arguments["revision"] = 1
        if page_case:
            if scenario == "document_page_limit":
                page_start, page_end = 0, 1
                arguments["max_chars"] = len(page_blocks[0])
            elif scenario == "document_page_offset_only":
                page_end = len(page_blocks)
                arguments["offset"] = page_start
            elif scenario == "document_page_end":
                page_start = page_end = len(page_blocks)
                arguments["offset"] = len(page_blocks) + 10
            else:
                arguments.update(offset=page_start, max_chars=len("".join(page_blocks[page_start:page_end])), revision=1)
    encoded = json.dumps(arguments)
    call = {"type": "function_call", "call_id": wire_call, "name": tool_name, "arguments": encoded}
    calls = []

    async def generation(incoming):
        body = await incoming.json()
        calls.append(body)
        assert incoming.headers["Authorization"] == "Bearer synthetic-v5-read"
        assert body["model"] == model.llm_name
        is_read = len(calls) == 1
        if protocol == "chat":
            if is_read:
                original_args = json.dumps({"task_id": "galaris://task/other"}) if scenario == "different_argument" else encoded
                name = "task_other" if scenario == "wrong_tool" else "task_get"
                deltas = [
                    {"role": "assistant", "tool_calls": [{"index": 0, "id": wire_call, "type": "function",
                        "function": {"name": name, "arguments": original_args[:12]}}]},
                    {"tool_calls": [{"index": 0, "function": {"arguments": original_args[12:]}}]},
                ]
            else:
                deltas = [{"role": "assistant", "content": answer}]
            wire = _historical_chat_wire(model.llm_name, first if is_read else terminal, deltas,
                                         "tool_calls" if is_read else "stop")
            return web.Response(text=wire, content_type="text/event-stream")
        assert body["store"] is False
        output = ([{**call, "id": item, "status": "completed"}] if is_read else [{
            "type": "message", "id": "msg_synthetic_answer", "role": "assistant", "status": "completed",
            "content": [{"type": "output_text", "annotations": [], "text": answer}],
        }])
        wire = responses_sse({
            "id": first if is_read else terminal, "object": "response", "model": model.llm_name,
            "status": "completed", "created_at": 1, "output": output,
            "usage": {"input_tokens": 12, "output_tokens": 3, "total_tokens": 15},
        }, empty_terminal=True)
        return web.Response(text=wire, content_type="text/event-stream")

    app = web.Application()
    app.router.add_post("/v1/chat/completions" if protocol == "chat" else "/v1/responses", generation)
    runner = web.AppRunner(app)
    await runner.setup()
    input_items = [{"role": "user", "content": prompt}]
    target_parameter = "uri" if document_case else "task_id"
    properties = {target_parameter: {"type": "string"}}
    if document_case:
        properties["revision"] = {"type": "integer"}
    if page_case:
        properties.update(offset={"type": "integer"}, max_chars={"type": "integer"})
    function = {"name": tool_name, "description": "Read the authorized resource.",
                "parameters": {"type": "object", "properties": properties, "required": [target_parameter]}}
    if protocol == "chat":
        body = {"model": model.code, "stream": True, "stream_options": {"include_usage": True},
                "messages": input_items, "tools": [{"type": "function", "function": function}]}
    else:
        body = {"model": model.code, "stream": True, "store": False, "input": input_items,
                "tools": [{"type": "function", "strict": False, **function}]}
    submitted = []

    async def submit(payload, response_type):
        key = uuid4()
        provider_request = ProtocolInferenceRequest(
            llm_id=model.id, agent_id=agent.id, task_id=task.id, task_attempt_id=original.id,
            agent_run_id=request.run_id, purpose="agent.exec", prompt=prompt, protocol=protocol,
            sdk_request=True, allow_profile_fallback=False, profile_fallback_resolved=True, body=payload,
        )
        response = await protocol_response(provider_request, inference_id=key)
        assert isinstance(response, StreamingResponse)
        raw = [chunk async for chunk in response.body_iterator]
        assert response_type in b"".join(raw)
        submitted.append((key, provider_request, raw))

    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        async with asyncio.timeout(30):
            await submit(body, b"[DONE]" if protocol == "chat" else b"response.function_call_arguments.done")
            value = await execute_native_mcp_tool(
                agent.id, runtime="internal", task_id=task.id, tool_name=tool_name, arguments=arguments,
                enabled_read_only=True,
            )
            returned = json.loads(value) if isinstance(value, str) else value
            if document is None:
                assert returned["id"] == str(target.id) and returned["resource_uri"] == arguments["task_id"]
            else:
                assert returned["uri"] == arguments["uri"] and returned["revision"] == 1
                assert returned["content_profile"] == "document" and returned["offset_unit"] == "block"
                if scenario == "document_incomplete":
                    assert returned["next_offset"] == 1
                elif page_case:
                    assert (returned["start"], returned["end"], returned["total"]) == (page_start, page_end, len(page_blocks))
                    assert returned.get("next_offset") == (page_end if page_end < len(page_blocks) else None)
                    assert returned["content"] == "".join(page_blocks[page_start:page_end])
                    assert returned["blocks"] == [{"number": i + 1, "html": page_blocks[i]} for i in range(page_start, page_end)]
                else:
                    assert returned["content"] == original_html and returned.get("next_offset") is None
                if scenario == "document_wrong_revision":
                    returned["revision"] = 123
                elif scenario == "document_wrong_content":
                    returned["content"] = returned["content"].replace("amber", "blue")
                    returned["blocks"][0]["html"] = returned["blocks"][0]["html"].replace("amber", "blue")
                elif scenario == "document_page_wrong_block":
                    # Preserve every concatenated byte and coordinate, but move a
                    # closing tag to the wrong block. A flat page hash cannot detect this.
                    assert len(returned["blocks"]) == 2 and returned["blocks"][0]["html"].endswith("</p>")
                    returned["blocks"][0]["html"] = returned["blocks"][0]["html"][:-4]
                    returned["blocks"][1]["html"] = "</p>" + returned["blocks"][1]["html"]
                elif scenario == "document_page_wrong_cursor":
                    returned["next_offset"] = page_end - 1
                elif scenario == "document_page_short":
                    # All receipt fields agree internally, but the original budget consumes two blocks.
                    returned["content"] = returned["blocks"][0]["html"]
                    returned["blocks"].pop()
                    returned["end"] = returned["next_offset"] = page_end - 1
                if scenario in {"document_wrong_revision", "document_wrong_content", "document_page_wrong_block",
                                "document_page_wrong_cursor", "document_page_short"}:
                    value = json.dumps(returned, separators=(",", ":"), ensure_ascii=False)
            serialized = value if isinstance(value, str) else json.dumps(value, separators=(",", ":"), ensure_ascii=False)
            saved_call = {"part_kind": "tool-call", "tool_name": tool_name, "tool_call_id": archive_call, "args": encoded}
            if protocol == "responses" and scenario != "composite":
                saved_call["id"] = item
            if scenario == "unexpected_item":
                saved_call["id"] = 42  # Not a missing ID, nor a valid Responses item ID.
            history = [
                {"kind": "request", "parts": [{"part_kind": "user-prompt", "content": prompt}]},
                {"kind": "response", "run_id": "sdk-run", "timestamp": current_time,
                 "provider_response_id": first, "provider_details": {"retain": ["synthetic", "+/opaque="]},
                 "parts": [saved_call]},
                {"kind": "request", "parts": [{"part_kind": "tool-return", "tool_name": tool_name,
                    "tool_call_id": archive_call, "outcome": "success", "content": value}]},
            ]
            if scenario == "opaque":
                history[1]["parts"].append({"part_kind": "provider-defined", "retained": "AB+/="})
            checkpoint = AgentRunCheckpoint(
                driver_code="internal", runtime_run_id=str(request.run_id), status="running",
                result=ExecutionResult(prompt=prompt, tools_used=[tool_name]),
                data={"version": 5, "resume_safe": True, "message_history": history, "effects": [{
                    "id": operation, "operation_id": operation, "tool_name": tool_name, "tool_call_id": archive_call,
                    "started_at": current_time, "response_ref": json.dumps(["sdk-run", current_time, first]),
                    "arguments": arguments, "status": "started" if scenario == "unknown" else "completed",
                    "outcome": "returned", "result": value, "policy_version": 5,
                    "effect_policy": "read", "concurrency_policy": "safe",
                }]},
            )
            await request.save_checkpoint(checkpoint)
            output = "Changed output" if scenario in {"different_return", "document_return_different"} else serialized
            if protocol == "chat":
                continuation = [*input_items, {"role": "assistant", "content": None, "tool_calls": [{
                    "id": wire_call, "type": "function", "function": {"name": "task_get", "arguments": encoded},
                }]}, {"role": "tool", "tool_call_id": wire_call, "content": output}]
                await submit({**body, "messages": continuation}, b"[DONE]")
            else:
                continuation = [*input_items, call, {"type": "function_call_output", "call_id": wire_call, "output": output}]
                await submit({**body, "input": continuation}, b"response.completed")
        # The historical SDK read has no service_task_mcp_receipts row.
        assert not (await db.scalars(select(TaskMcpReceipt).where(TaskMcpReceipt.task_id == task.id))).all()
        truncated_inference = None
        if scenario in {"truncated_first", "truncated_terminal"}:
            truncated_inference = submitted[int(scenario == "truncated_terminal")][0]
            truncated = await db.scalar(select(LLMCallEvent).where(
                LLMCallEvent.inference_id == truncated_inference, LLMCallEvent.payload["kind"].astext == "wire",
            ).order_by(LLMCallEvent.inference_sequence.desc()).limit(1))
            token = b"[DONE]" if protocol == "chat" else b"response.completed"
            assert truncated is not None and token in b64decode(truncated.payload["wire"]["data"])
            await db.delete(truncated)
        if protocol == "chat":
            original_call = await db.scalar(select(LLMCall).join(
                LLMInferenceAttempt, LLMInferenceAttempt.id == LLMCall.inference_attempt_id,
            ).where(LLMInferenceAttempt.inference_id == submitted[0][0]))
            assert original_call is not None and original_call.upstream_request_id == first
            assert original_call.finish_reason == "tool_calls" and len(original_call.tool_calls) == 1
            if scenario == "wrong_exchange_id":
                original_call.upstream_request_id = terminal
            elif scenario == "ledger_changed":
                original_call.tool_calls = [{**original_call.tool_calls[0], "name": "unrelated_tool"}]
        read_again = AsyncMock(side_effect=AssertionError("Recovery must not read another Task result"))
        monkeypatch.setattr(task_mcp, "get_task", read_again)
        document_read_again = AsyncMock(side_effect=AssertionError("Recovery must not read Document content"))
        original_read_count = None
        if document is not None and document_owner is not None:
            edited = await document_api.update_item(document.id, DocumentUpdate(
                expected_revision=1, payload=DocumentPayload(text="<p>Newly edited synthetic observation.</p>"),
            ), actor_agent_id=document_owner.id)
            assert edited.revision == 2 and edited.content_hash != sha256(original_html.encode()).hexdigest()
            source = await db.scalar(select(DocumentRevision.content_hash).where(
                DocumentRevision.document_id == document.id, DocumentRevision.revision == 1,
            ))
            assert source == sha256(original_html.encode()).hexdigest()
            if scenario == "document_page_archive_corrupt":
                # The selected page is untouched, but the full archived bytes
                # no longer match their immutable digest. Deny nevertheless.
                await db.execute(update(DocumentRevision).where(
                    DocumentRevision.document_id == document.id, DocumentRevision.revision == 1,
                ).values(content=original_html.replace("amber", "umber")))
            elif scenario == "document_page_archive_missing":
                await db.execute(delete(DocumentRevision).where(
                    DocumentRevision.document_id == document.id, DocumentRevision.revision == 1,
                ))
            original_read_count = await db.scalar(select(Document.access_count).where(Document.id == document.id))
            monkeypatch.setattr(document_api, "read_file_resource_text", document_read_again)
            monkeypatch.setattr(document_api.resource_service, "get_item", document_read_again)
        await db.refresh(task)
        await db.refresh(original, attribute_names=["data"])
        interrupted = task.data[facade.RUN_CHECKPOINT_DATA_KEY]
        assert original.data["agent_checkpoint"] == interrupted
        original.status = TaskAttemptStatus.RETRY.value
        original.finished_at = datetime.now(timezone.utc)
        task.lease_token, task.attempt_count = uuid4(), 2
        renewed = TaskAttempt(task_id=task.id, attempt_number=2, phase="EXEC", data={},
                              status="CLAIMED", worker_id="synthetic-renewed", lease_token=task.lease_token)
        db.add(renewed)
        await db.commit()
        resumed = await facade.build_run_request(task)
        assert resumed.driver_code == "internal" and resumed.run_id == request.run_id and resumed.attempt_id == renewed.id
        if scenario == "object_revoked":
            target.deleted_at = datetime.now(timezone.utc)
        if scenario in {"service_revoked", "document_service_revoked", "document_page_service_revoked"}:
            task_connection = await db.scalar(select(Connection.id).join(ServiceModel).where(
                Connection.agent_id == agent.id, ServiceModel.code == ("file_sharing" if document_case else "task"),
            ))
            await set_connection_function_state(task_connection, tool_name, "ask")
        if scenario in {"document_acl_revoked", "document_page_acl_revoked"}:
            assert document is not None and document_owner is not None
            await document_service.share_document(document.id, owner_agent_id=document_owner.id, target_agent_id=agent.id,
                                                  access="none", task_id=None)
        if scenario == "expired":
            task.lease_expires_at = datetime.now(timezone.utc) - timedelta(seconds=1)
        await db.commit()
        if (scenario in {"read", "document_read", "document_explicit_revision", "document_page_after_offset",
                         "document_page_limit", "document_page_offset_only", "document_page_end"}
                or (scenario == "composite" and protocol == "responses")):
            result = await facade.run(resumed)
            assert result.success and result.result == answer and result.tools_used == [tool_name]
            assert result.usage.requests == 2 and result.usage.tool_calls == 1
            await db.refresh(task)
            await db.refresh(renewed, attribute_names=["data"])
            completed = task.data[facade.RUN_CHECKPOINT_DATA_KEY]
            assert renewed.data["agent_checkpoint"] == completed
            assert completed["driver_code"] == "internal" and completed["runtime_run_id"] == str(request.run_id)
            assert completed["status"] == "completed" and completed["data"]["message_history"] == history
            assert completed["data"]["effects"] == interrupted["data"]["effects"]
            receipt = completed["data"]["legacy_completed_exchange"]["task_read"]
            assert receipt["operation_id"] == operation and receipt["first_provider_response_id"] == first
            if document is not None:
                assert receipt["tool_name"] == "file_read" and receipt["document_revision"] == 1
                if page_case:
                    blocks = page_blocks[page_start:page_end]
                    assert receipt["content_sha256"] == sha256("".join(blocks).encode()).hexdigest()
                    assert receipt["document_page"]["blocks_sha256"] == sha256(
                        json.dumps(blocks, separators=(",", ":"), ensure_ascii=False).encode(),
                    ).hexdigest()
                    assert receipt["document_page"]["start"] == page_start and receipt["document_page"]["end"] == page_end
                else:
                    assert receipt["content_sha256"] == sha256(original_html.encode()).hexdigest()
                    assert "document_page" not in receipt
            reloaded = await facade.build_run_request(task)
            assert (await facade.run(reloaded)).result == answer
            if document is not None and document_owner is not None:
                await document_service.share_document(document.id, owner_agent_id=document_owner.id, target_agent_id=agent.id,
                                                      access="none", task_id=None)
            else:
                target.deleted_at = datetime.now(timezone.utc)
            await db.commit()
            with pytest.raises(HarnessCheckpointError, match="no longer authorized"):
                await facade.run(reloaded)
        else:
            cause = "no longer authorized" if (scenario.endswith("revoked") or scenario in {
                "document_wrong_revision", "document_wrong_content",
                "document_page_wrong_block", "document_page_archive_corrupt", "document_page_archive_missing",
                "document_page_short",
            }) else "cannot be verified"
            with pytest.raises(HarnessCheckpointError, match=cause):
                await facade.run(resumed)
            await db.refresh(task)
            assert task.data[facade.RUN_CHECKPOINT_DATA_KEY] == interrupted
        for key, provider_request, raw in submitted:
            if key == truncated_inference:
                continue
            _, replay = await read_completed_protocol_stream(key, provider_request)
            assert [chunk async for chunk in replay] == raw
        paid = (await db.scalars(select(LLMCall).where(LLMCall.task_id == task.id))).all()
        assert len(calls) == len(paid) == 2 and all(
            call.task_attempt_id == original.id and call.status == "completed" for call in paid
        )
        read_again.assert_not_awaited()
        if document is not None:
            assert await db.scalar(select(Document.access_count).where(Document.id == document.id)) == original_read_count
            document_read_again.assert_not_awaited()
    finally:
        await runner.cleanup()


def _png_data(tag: str) -> bytes:
    output = BytesIO()
    metadata = PngImagePlugin.PngInfo()
    metadata.add_text("Description", tag)
    Image.new("RGB", (4, 4), "blue").save(output, "PNG", pnginfo=metadata)
    return output.getvalue()


def _jpeg_data(tag: bytes = b"") -> bytes:
    output = BytesIO()
    Image.new("RGB", (4, 4), "blue").save(output, "JPEG")
    image = output.getvalue()
    # A standard JPEG comment adds distinct, valid original bytes without
    # changing file length across the original and mismatching test image.
    return image[:2] + b"\xff\xfe" + (len(tag) + 2).to_bytes(2, "big") + tag + image[2:] if tag else image


@pytest.mark.asyncio
@pytest.mark.parametrize(("protocol", "scenario"), [
    ("chat", "text"), ("chat", "opaque"),
    ("responses", "text"), ("responses", "empty_terminal"), ("responses", "opaque"),
    ("responses", "png"), ("responses", "png_different"), ("responses", "png_no_registry"),
    ("responses", "png_late_registry"), ("responses", "png_preview"), ("responses", "png_revoked"),
    ("responses", "png_group"), ("responses", "png_group_four"), ("responses", "png_group_five"),
    ("responses", "png_group_reordered"), ("responses", "png_group_duplicate"),
    ("responses", "png_group_different"), ("responses", "png_group_no_registry"),
    ("responses", "png_group_preview"), ("responses", "png_group_omitted"), ("responses", "png_group_mixed"),
    ("responses", "png_group_revoked"), ("responses", "png_group_opaque"),
    ("responses", "png_group_mixed_jpeg_first"), ("responses", "png_group_mixed_different"),
    ("responses", "png_group_mixed_wrong_mime"), ("responses", "png_group_mixed_revoked"),
    ("responses", "png_group_mixed_no_registry"), ("responses", "png_group_mixed_reordered"),
    ("responses", "png_group_jpeg_only"),
])
async def test_settles_nonterminal_legacy_task_from_the_original_wire(
    inference_db, monkeypatch, unused_tcp_port, chat_completions_sse, responses_sse, protocol, scenario,
) -> None:
    assert runtime_binary(RuntimeFeature.LEGACY_TASK_COMPLETION) is not None
    with_png = scenario.startswith("png")
    group = scenario.startswith("png_group")
    mixed = scenario.startswith("png_group_mixed")
    if with_png:
        assert runtime_binary(RuntimeFeature.LEGACY_PNG_TASK_COMPLETION) is not None
    if group:
        assert runtime_binary(RuntimeFeature.LEGACY_PNG_GROUP_TASK_COMPLETION) is not None
    if mixed or scenario == "png_group_jpeg_only":
        assert runtime_binary(RuntimeFeature.LEGACY_MIXED_DOCUMENT_IMAGE_TASK_COMPLETION) is not None
    db = inference_db
    catalog = "deepseek" if protocol == "chat" else "openai-api"
    provider = await db.scalar(select(LLMProvider).where(LLMProvider.catalog_code == catalog))
    if provider is None:
        provider = LLMProvider(name="Synthetic provider", catalog_code=catalog)
    provider.base_url = f"http://127.0.0.1:{unused_tcp_port}/v1"
    provider.api_key = get_encryption_service().encrypt("synthetic-key")
    provider.is_active = True
    model = LLM(
        provider=provider, code=f"legacy-completion-{uuid4().hex}",
        llm_name="deepseek-chat" if protocol == "chat" else "gpt-4.1", label="Synthetic text provider",
    )
    requester = UserModel(email=f"legacy-{uuid4().hex}@example.test", hashed_password="unused")
    db.add_all([model, requester])
    await db.flush()
    agent = Agent(
        code=f"checkpoint-{uuid4().hex}", first_name="Synthetic", last_name="Agent",
        title=Title(label="Synthetic", gender="F"), agent_driver="internal", user_id=requester.id,
    )
    prompt, answer = "Describe the synthetic report.", "The synthetic report is ready."
    db.add(agent)
    await db.flush()
    sources = []
    owner = None
    if with_png:
        author = UserModel(email=f"legacy-author-{uuid4().hex}@example.test", hashed_password="unused")
        db.add(author)
        await db.flush()
        owner = Agent(
            code=f"checkpoint-owner-{uuid4().hex}", first_name="Synthetic", last_name="Owner",
            title=agent.title, agent_driver="internal", user_id=author.id,
        )
        db.add(owner)
        await db.flush()
        count = {"png_group_four": 4, "png_group_five": 5}.get(scenario, 2 if group else 1)
        for index in range(count):
            jpeg_index = 0 if scenario == "png_group_mixed_jpeg_first" else count - 1
            jpeg = (mixed and index == jpeg_index) or scenario == "png_group_jpeg_only"
            kind = "jpeg" if jpeg else "png"
            image = _jpeg_data(b"Synthetic JPEG") if jpeg else _png_data(f"Synthetic attachment {index}")
            document = await document_service.create_document(
                owner_agent_id=owner.id, title=f"Synthetic private report {index}", content="<p>PNG source</p>",
                task_id=None,
            )
            attachment = await file_share.resource_create(
                ResourceContext(owner.id, "internal"), f"document://{document.id}/attachments/", image,
                name="source.jpg" if jpeg else "source.png",
            )
            await document_service.share_document(
                document.id, owner_agent_id=owner.id, target_agent_id=agent.id, access="read", task_id=None,
            )
            sources.append((document.id, attachment.uri, kind, image))

    async def revoke_image_access() -> None:
        assert owner is not None and sources
        # A group cannot be accepted from the first source alone.
        document_id, _, _, _ = sources[-1]
        await document_service.share_document(
            document_id, owner_agent_id=owner.id, target_agent_id=agent.id, access="none", task_id=None,
        )
        await db.commit()

    token = uuid4()
    now = datetime.now(timezone.utc)
    declared = [uri for _, uri, _, _ in sources]
    if scenario == "png_group_duplicate":
        declared.append(declared[0])
    task = Task(
        label="Synthetic report", objective=f"<p>{prompt}</p>", status=TaskStatus.EXEC,
        agent=agent, data={"resource_uris": declared} if sources else {},
        lease_token=token, lease_expires_at=now + timedelta(minutes=5),
        attempt_count=1, requester_user_id=requester.id,
    )
    db.add(task)
    await db.flush()
    original = TaskAttempt(
        task_id=task.id, attempt_number=1, phase="DISPATCH", data={},
        status="CLAIMED", worker_id="synthetic", lease_token=token,
    )
    db.add(original)
    await db.commit()
    monkeypatch.setattr(facade, "resolve_execution_model", AsyncMock(return_value=ResolvedModel(
        id=model.id, code=model.code, model_name=model.llm_name, label=model.label, requested_effort="standard",
    )))
    monkeypatch.setattr(facade, "_build_task_run_context", AsyncMock(return_value=AgentRunContext()))
    monkeypatch.setattr(executor_service, "executor_instructions", AsyncMock(return_value=""))
    request = await facade.build_run_request(task)
    assert request.driver_code == "internal" and request.attempt_id == original.id
    await HarnessRunCheckpoint(request, result_factory=lambda: ExecutionResult(prompt=prompt)).begin_run()
    calls = []

    async def generation(incoming):
        body = await incoming.json()
        calls.append(body)
        assert body["model"] == model.llm_name
        assert incoming.headers["Authorization"] == "Bearer synthetic-key"
        if protocol == "chat":
            wire = chat_completions_sse(
                model.llm_name, text=answer, reasoning="Opaque thought" if scenario == "opaque" else "",
            )
        else:
            output = [{
                "id": "synthetic-item", "type": "message", "role": "assistant", "status": "completed",
                "content": [{"type": "output_text", "annotations": [], "text": answer}],
            }]
            if scenario in {"opaque", "png_group_opaque"}:
                output.insert(0, {"id": "synthetic-reasoning", "type": "reasoning", "summary": [],
                                  "encrypted_content": "preserve-these-opaque-provider-bytes"})
            wire = responses_sse({
                "id": "synthetic-responses", "object": "response", "model": model.llm_name,
                "status": "completed", "created_at": 1, "output": output,
                "usage": {"input_tokens": 12, "output_tokens": 3, "total_tokens": 15},
            }, empty_terminal=scenario == "empty_terminal")
        return web.Response(text=wire, content_type="text/event-stream")

    server = web.Application()
    server.router.add_post("/v1/chat/completions" if protocol == "chat" else "/v1/responses", generation)
    runner = web.AppRunner(server)
    await runner.setup()
    key = uuid4()
    payload = ({"messages": [{"role": "user", "content": prompt}]} if protocol == "chat" else {
        "input": [{"type": "message", "role": "user", "content": [{"type": "input_text", "text": prompt}]}],
        "store": False,
    })
    image_urls = []
    if sources:
        # Exact EasyInputMessageParam emitted by the original SDK for the
        # prompt and ordered [URI marker, BinaryContent] pairs.
        parts = [{"type": "input_text", "text": prompt}]
        submitted = sources[::-1] if scenario.endswith("reordered") else sources
        for index, (_, uri, kind, image_bytes) in enumerate(submitted):
            if index == len(sources) - 1:
                if scenario in {"png_different", "png_group_different"}:
                    replacement = _png_data(f"Different attachment {index}")
                    assert len(replacement) == len(image_bytes)
                    image_bytes = replacement
                if scenario in {"png_preview", "png_group_preview"}:
                    kind, image_bytes = "jpeg", _jpeg_data()
                if scenario == "png_group_mixed_different":
                    replacement = _jpeg_data(b"Different JPEG")
                    assert len(replacement) == len(image_bytes)
                    image_bytes = replacement
                if scenario == "png_group_mixed_wrong_mime":
                    kind = "png"
                if scenario == "png_group_omitted":
                    parts.append({"type": "input_text", "text": f"[Media not supplied natively: {uri}]"})
                    continue
            image_url = f"data:image/{kind};base64,{b64encode(image_bytes).decode('ascii')}"
            image_urls.append(image_url)
            parts.extend([
                {"type": "input_text", "text": f"[Native media for {uri}]"},
                {"type": "input_image", "image_url": image_url, "detail": "auto"},
            ])
        payload["input"] = [{"role": "user", "content": parts}]
    provider_request = ProtocolInferenceRequest(
        llm_id=model.id, agent_id=agent.id, task_id=task.id, task_attempt_id=original.id,
        agent_run_id=request.run_id, purpose="agent.exec", prompt=prompt, protocol=protocol,
        sdk_request=True, allow_profile_fallback=False, profile_fallback_resolved=True,
        body={"model": model.code, "stream": True, **payload},
    )
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        async with asyncio.timeout(30):
            response = await protocol_response(provider_request, inference_id=key)
            assert isinstance(response, StreamingResponse)
            original_wire = [chunk async for chunk in response.body_iterator]
        assert len(calls) == 1
        assert (b"[DONE]" if protocol == "chat" else b"response.completed") in b"".join(original_wire)
        if sources:
            assert calls[0]["input"] == payload["input"]
            original_request = (await db.get(LLMInference, key, populate_existing=True)).request
            assert original_request["body"]["input"] == payload["input"]
        if scenario.endswith("revoked"):
            await revoke_image_access()
        if scenario.endswith("no_registry"):
            await db.execute(text("DELETE FROM file_aliases WHERE uri = :uri"), {"uri": sources[-1][1]})
        if scenario == "png_late_registry":
            await db.execute(text("""
                UPDATE files SET created_at = statement_timestamp() + interval '1 minute'
                 WHERE id = (SELECT file_id FROM file_aliases WHERE uri = :uri)
            """), {"uri": sources[-1][1]})
        await db.commit()

        # The provider committed success, but the original lease was lost before
        # the Task could record a result. Claim a different attempt for the same run.
        await db.refresh(task)
        assert not (task.execution_result or {}).get("result")
        nonterminal = task.data[facade.RUN_CHECKPOINT_DATA_KEY]
        assert nonterminal["status"] == "running"
        await db.refresh(original, attribute_names=["data"])
        original.status = TaskAttemptStatus.RETRY.value
        original.finished_at = datetime.now(timezone.utc)
        next_token = uuid4()
        task.lease_token, task.attempt_count = next_token, 2
        renewed = TaskAttempt(
            task_id=task.id, attempt_number=2, phase="EXEC", data={},
            status="CLAIMED", worker_id="synthetic-restarted", lease_token=next_token,
        )
        db.add(renewed)
        await db.commit()
        resumed = await facade.build_run_request(task)
        assert resumed.driver_code == "internal" and resumed.run_id == request.run_id
        assert resumed.attempt_id == renewed.id and resumed.attempt_id != original.id
        materialize = AsyncMock(side_effect=AssertionError("Recovery cannot reread attachment bytes"))
        monkeypatch.setattr(file_share, "materialize_resource", materialize)
        if scenario not in {
            "text", "empty_terminal", "png", "png_group", "png_group_four", "png_group_mixed", "png_group_mixed_jpeg_first",
        }:
            message = f"Task {sources[-1][2].upper()} is not readable" if scenario.endswith("revoked") else "cannot be verified"
            with pytest.raises(HarnessCheckpointError, match=message):
                await facade.run(resumed)
            await db.refresh(task, attribute_names=["data"])
            assert task.data[facade.RUN_CHECKPOINT_DATA_KEY] == nonterminal
        else:
            result = await facade.run(resumed)
            assert result.success and result.result == answer
            assert result.usage.requests == 1
            assert result.metadata["inference_backend"] == "rust_legacy_recovery"
            await db.refresh(task, attribute_names=["data"])
            await db.refresh(renewed, attribute_names=["data"])
            terminal = task.data[facade.RUN_CHECKPOINT_DATA_KEY]
            assert renewed.data["agent_checkpoint"] == terminal
            assert terminal["driver_code"] == "internal" and terminal["runtime_run_id"] == str(request.run_id)
            assert terminal["status"] == "completed" and terminal["result"]["result"] == answer
            source = terminal["data"]["legacy_completed_exchange"]
            assert source["source_attempt_id"] == str(original.id) and source["inference_id"] == str(key)
            assert source["provider_response_id"] == f"synthetic-{protocol}"
            observed = await facade.build_run_request(task)
            assert (await facade.run(observed)).result == answer
            if sources:
                receipts = [
                    {"uri": uri, "size_bytes": len(image), **({"media_type": "image/jpeg"} if kind == "jpeg" else {})}
                    for _, uri, kind, image in sources
                ]
                assert source["attachment"] == (receipts if group else receipts[0])
                assert all(image_url not in str(terminal) for image_url in image_urls)
                await revoke_image_access()
                observed = await facade.build_run_request(task)
                with pytest.raises(HarnessCheckpointError, match=f"Task {sources[-1][2].upper()} is not readable"):
                    await facade.run(observed)
                await db.refresh(task, attribute_names=["data"])
                assert task.data[facade.RUN_CHECKPOINT_DATA_KEY] == terminal
        _, replay = await read_completed_protocol_stream(key, provider_request)
        assert [chunk async for chunk in replay] == original_wire
        materialize.assert_not_awaited()
        if sources:
            assert (await db.get(LLMInference, key, populate_existing=True)).request == original_request
            [call] = (await db.scalars(select(LLMCall).where(LLMCall.task_id == task.id))).all()
            assert call.task_attempt_id == original.id and call.status == "completed"
            assert all(image_url not in str(call.request_messages) for image_url in image_urls if image_url.startswith("data:image/png;"))
        assert len(calls) == 1, "The original physical generation is never repeated."
    finally:
        await runner.cleanup()
