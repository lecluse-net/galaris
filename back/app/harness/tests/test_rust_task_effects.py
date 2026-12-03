"""Verify Task approval and write recovery through the scheduler and MCP."""

import asyncio
import json
from unittest.mock import AsyncMock
from uuid import uuid4

import pytest
from aiohttp import web
from sqlalchemy import select

from app.agent import executor_service, facade, registry
from app.agent.contracts import AgentRunContext, ResolvedModel
from app.chat.tests.test_native_facade import _scope
from app.connection import Connection
from app.connection.facade import set_connection_function_state
from app.document.models import Document
from app.harness import rust_driver, rust_task_effects, rust_task_loop
from app.harness.mcp_toolset import ExecutionEvidenceClient
from app.llm import legacy_protocol_decoder
from app.llm.models import LLMCall, LLMInference
from app.llm.provider_models import LLM, LLMProvider
from app.services import ServiceModel, sync_integrated_service_connections
from app.services.authorization_models import ActionAuthorization
from app.services.facade import (
    answer_action, read_committed_task_authorization, read_committed_task_dispatch, wake_authorization_context,
)
from app.services.models import TaskMcpReceipt
from app.task import initialize_scope, scheduler
from app.task.models import Task, TaskAttempt, TaskStatus
from core.database import get_db_session
from core.util import get_encryption_service
from tests import conftest as inference_fixtures
from tests.authorization_fixtures import grant_privileges


chat_completions_sse = inference_fixtures.chat_completions_sse
responses_sse = inference_fixtures.responses_sse


@pytest.mark.asyncio
@pytest.mark.parametrize(("provider_code", "scenario"), [
    ("openrouter", "approved"), ("deepseek", "denied"),
    ("deepseek", "recover_write"), ("openrouter", "unknown_write"),
    ("deepseek", "recover_unsubmitted"),
    ("openai-api", "approved"),
])
async def test_task_write_survives_approval_and_restart_without_repeating_dispatch(
    inference_db, monkeypatch, unused_tcp_port, responses_sse, chat_completions_sse, provider_code, scenario,
):
    chat = provider_code == "deepseek"
    needs_approval = scenario in {"approved", "denied"}
    db = inference_db
    agent, owner, _ = await _scope(db)
    agent.agent_driver = rust_driver.RUST_HARNESS.code
    await grant_privileges(db, owner.id, "PERMISSION_DECIDE")
    await sync_integrated_service_connections(agent.id)
    connection = await db.scalar(select(Connection).join(ServiceModel).where(
        Connection.agent_id == agent.id, ServiceModel.code == "file_sharing",
    ))
    assert connection is not None
    await set_connection_function_state(connection.id, "file_create", "ask" if needs_approval else "enabled", commit=False)
    provider = await db.scalar(select(LLMProvider).where(LLMProvider.catalog_code == provider_code))
    if provider is None:
        provider = LLMProvider(name="Synthetic provider", catalog_code=provider_code)
        db.add(provider)
    provider.base_url = f"http://127.0.0.1:{unused_tcp_port}/v1"
    provider.api_key = get_encryption_service().encrypt("synthetic-key")
    provider.is_active = True
    llm = LLM(provider=provider, code=f"task-effects-{uuid4().hex}",
              llm_name="gpt-5.4" if provider_code == "openai-api" else "deepseek-chat" if chat else "deepseek/deepseek-chat",
              label="Synthetic effect model",
              cost_per_input_token=1, cost_per_output_token=2)
    title = f"Synthetic report {uuid4().hex[:6]}"
    document_body = "<p>The synthetic report contains a single finding.</p>"
    task = Task(label=title, objective=f"<p>Create a text document named {title}.</p>",
                status=TaskStatus.DISPATCH, agent=agent, requester_user_id=owner.id,
                data={} if scenario == "approved" else {"plan_tools": ["file_create"]})
    db.add_all([task, llm])
    await db.flush()
    if scenario == "approved":
        await initialize_scope(task)
    task_id, agent_id, owner_id, llm_id = task.id, agent.id, owner.id, llm.id
    await db.commit()
    monkeypatch.setattr(rust_driver.settings, "APP_ENV", "dev")
    monkeypatch.setitem(registry._DRIVER_SPECS, rust_driver.RUST_HARNESS.code, rust_driver.RUST_HARNESS)
    monkeypatch.setattr(facade, "_build_task_run_context", AsyncMock(return_value=AgentRunContext()))
    monkeypatch.setattr(executor_service, "executor_instructions", AsyncMock(return_value=""))
    monkeypatch.setattr(facade, "resolve_execution_model", AsyncMock(return_value=ResolvedModel(
        id=llm_id, code=llm.code, model_name=llm.llm_name, label=llm.label, requested_effort="standard",
    )))
    fallback = AsyncMock(side_effect=AssertionError("The admitted Task must use the native effect loop."))
    monkeypatch.setattr(rust_driver, "run_rust_task_text", fallback)
    monkeypatch.setattr(legacy_protocol_decoder, "decode_protocol", fallback)

    def forbid_checkpoint_fallback(*_args):
        pytest.fail("The Task loop used the contextual checkpoint codec.")

    monkeypatch.setattr(rust_task_loop, "_seal_legacy", forbid_checkpoint_fallback)
    monkeypatch.setattr(rust_task_loop, "_restore_legacy", forbid_checkpoint_fallback)
    monkeypatch.setattr(rust_task_effects, "_settle_legacy", forbid_checkpoint_fallback)

    calls = []
    received = []
    dispatches = []
    interruption = asyncio.Event()
    unsubmitted_id = None
    invoke = ExecutionEvidenceClient.call_tool

    async def observe(self, name, arguments=None, **options):
        dispatches.append(name)
        return await invoke(self, name, arguments, **options)

    monkeypatch.setattr(ExecutionEvidenceClient, "call_tool", observe)
    if scenario == "recover_write":
        settle = rust_task_loop.settle_task_tool

        async def hold_after_effect(origin, catalog, receipt, *, replay, **options):
            disposition = await settle(origin, catalog, receipt, replay=replay, **options)
            if not replay and receipt.authorized:
                interruption.set()
                await asyncio.Future()
            return disposition

        monkeypatch.setattr(rust_task_loop, "settle_task_tool", hold_after_effect)
    if scenario == "unknown_write":
        guard = rust_task_effects._before_effect

        async def hold_after_claim(origin):
            await guard(origin)
            interruption.set()
            await asyncio.Future()

        monkeypatch.setattr(rust_task_effects, "_before_effect", hold_after_claim)
    if scenario == "recover_unsubmitted":
        relay = rust_task_loop.relay_native_turn

        async def hold_before_provider(process, request, *, inference_id, replay, **options):
            nonlocal unsubmitted_id
            if len(calls) == 1 and not replay and unsubmitted_id is None:
                unsubmitted_id = inference_id
                interruption.set()
                await asyncio.Future()
            return await relay(process, request, inference_id=inference_id, replay=replay, **options)

        monkeypatch.setattr(rust_task_loop, "relay_native_turn", hold_before_provider)

    async def respond(request):
        body = await request.json()
        assert request.headers.get("Authorization") == "Bearer synthetic-key" and body["stream"] is True
        if provider_code == "openai-api":
            assert body["store"] is False and body["include"] == ["reasoning.encrypted_content"]
            assert all(tool["strict"] is False for tool in body.get("tools", []))
        index = len(calls)
        calls.append(body)
        arguments = json.dumps({"path": "document://", "name": title, "content": document_body})
        if index == 0:
            offered = {tool["function"]["name"] if chat else tool["name"] for tool in body["tools"]}
            assert {"file_create", "file_read"} <= offered
            assert "process_start" not in offered
            item = {"type": "function_call", "status": "completed", "id": "tool-item", "call_id": "create-1",
                    "name": "file_create", "arguments": arguments}
            answer = ""
        else:
            if chat:
                receipts = [item for item in body["messages"] if item.get("role") == "tool"]
                identity, content = "tool_call_id", "content"
            else:
                receipts = [item for item in body["input"] if item.get("type") == "function_call_output"]
                identity, content = "call_id", "output"
            assert [receipt[identity] for receipt in receipts] == ["create-1", "read-2"][:index]
            if index == 1:
                received.append(json.loads(receipts[0][content]))
            uri = received[0].get("uri")
            answer = f'<p>Created <a href="{uri}">{title}</a>.</p>' if uri else "<p>The request was declined.</p>"
            item = {"type": "message", "id": "answer", "role": "assistant", "status": "completed",
                    "content": [{"type": "output_text", "annotations": [], "text": answer}]}
            if scenario == "approved" and index == 1:
                assert uri and uri.startswith("document://")
                item = {"type": "function_call", "status": "completed", "id": "read-item", "call_id": "read-2",
                        "name": "file_read", "arguments": json.dumps({"uri": uri})}
            if index == 2:
                assert document_body in receipts[1][content]
        wire = chat_completions_sse(
            body["model"], text=answer, tool=(
                item["name"], item["call_id"], item["arguments"],
            ) if item["type"] == "function_call" else None,
        ) if chat else responses_sse({
            "id": f"resp-{index}", "object": "response", "model": body["model"], "created_at": 1,
            "status": "completed", "output": [item],
            "usage": {"input_tokens": 12, "output_tokens": 3, "total_tokens": 15},
        })
        return web.Response(text=wire, content_type="text/event-stream")

    async def start():
        claim = await scheduler._claim_specific(task_id, priority=0)
        assert claim is not None
        return asyncio.create_task(scheduler._run_claimed_action(claim[0], claim[1], claim[-1]))

    server = web.Application()
    server.router.add_post("/v1/chat/completions" if chat else "/v1/responses", respond)
    runner = web.AppRunner(server, handler_cancellation=True)
    await runner.setup()
    work = None
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        async with asyncio.timeout(30):
            work = await start()
            if needs_approval:
                await work
                async with get_db_session() as observer:
                    saved = await observer.get(Task, task_id)
                    assert saved is not None and saved.paused and saved.status == TaskStatus.DISPATCH
                    [attempt] = list(await observer.scalars(select(TaskAttempt).where(TaskAttempt.task_id == task_id)))
                    assert attempt.status == "WAITING_APPROVAL" and saved.lease_token is None
                    assert await observer.scalar(select(Document.id).where(Document.title == title)) is None
                    assert await observer.scalar(select(TaskMcpReceipt.id).where(TaskMcpReceipt.task_id == task_id)) is None
                    [approval] = list(await observer.scalars(select(ActionAuthorization).where(
                        ActionAuthorization.context_key == f"task:{task_id}",
                    )))
                    approval_id = approval.id
                    assert saved.data["authorization_requests"] == [str(approval_id)]
                    assert approval.capability_name == "file_create" and approval.status == "pending"
                    assert await read_committed_task_authorization(agent_id, task_id, approval_id) == "pending"
                    assert await read_committed_task_authorization(agent_id, uuid4(), approval_id) == "invalidated"
                    assert await answer_action(approval_id, user_id=owner_id, approved=scenario == "approved")
                assert await wake_authorization_context(agent_id, f"task:{task_id}")
            else:
                await interruption.wait()
                work.cancel()
                await asyncio.gather(work, return_exceptions=True)
                assert work.cancelled()
                if unsubmitted_id is not None:
                    async with get_db_session() as observer:
                        assert await observer.get(LLMInference, unsubmitted_id) is None
            assert len(calls) == 1
            work = await start()
            await work
        async with get_db_session() as observer:
            saved = await observer.get(Task, task_id)
            assert saved is not None
            documents = list(await observer.scalars(select(Document).where(Document.title == title)))
            dispatch_receipts = list(await observer.scalars(select(TaskMcpReceipt).where(TaskMcpReceipt.task_id == task_id)))
            for entry in dispatch_receipts:
                status = "acknowledged" if entry.acknowledged else "claimed"
                assert await read_committed_task_dispatch(agent_id, task_id, entry.tool_name, entry.operation_uuid) == status
                assert await read_committed_task_dispatch(agent_id, task_id, "other_tool", entry.operation_uuid) == "conflicting"
            ledger = list(await observer.scalars(select(LLMCall).where(
                LLMCall.task_id == task_id, LLMCall.llm_id == llm_id,
            ).order_by(LLMCall.started_at)))
            assert len({call.agent_run_id for call in ledger}) == 1
            assert dispatches == (["file_create", "file_create", "file_read"] if scenario == "approved" else ["file_create"])
            if scenario == "unknown_write":
                assert saved.status == TaskStatus.ERROR and "not confirmed" in saved.last_error
                assert len(calls) == len(ledger) == 1 and not received and not documents
                assert [receipt.acknowledged for receipt in dispatch_receipts] == [False]
            else:
                assert saved.status == TaskStatus.SUCCESS, saved.last_error
                result = saved.get_execution_result()
                assert result is not None and result.metadata["inference_backend"] == "rust_task_effects"
                request_count = 3 if scenario == "approved" else 2
                assert len(calls) == len(ledger) == request_count and ledger[0].task_attempt_id != ledger[1].task_attempt_id
                assert result.usage.requests == request_count and result.usage.tool_calls == request_count - 1
                assert "authorization_requests" not in saved.data
                [receipt] = received
                if scenario == "denied":
                    assert receipt["authorization_status"] == "denied" and not documents and not dispatch_receipts
                else:
                    [document] = documents
                    assert receipt["uri"] == f"document://{document.id}"
                    assert document_body in document.content and receipt["uri"] in result.result
                    expected = {"file_create", "file_read"} if scenario == "approved" else {"file_create"}
                    assert {row.tool_name for row in dispatch_receipts if row.acknowledged} == expected
            assert all(call.status == "completed" for call in ledger)
            if unsubmitted_id is not None:
                assert (await observer.get(LLMInference, unsubmitted_id)).status == "completed"
        fallback.assert_not_called()
    finally:
        if work is not None:
            work.cancel()
            await asyncio.gather(work, return_exceptions=True)
        await runner.cleanup()
