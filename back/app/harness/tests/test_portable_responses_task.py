"""A durable Task keeps its mounted tool on provider-specific transport lanes."""

import asyncio
import json
from dataclasses import replace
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
from app.document import document_service
from app.harness import rust_driver, rust_task_loop
from app.llm.models import LLMCall
from app.llm.provider_models import LLM, LLMProvider
from app.services import sync_integrated_service_connections
from app.services.models import TaskMcpReceipt
from app.skill import skill_service
from app.task.models import Task, TaskAttempt, TaskStatus
from core.user import UserModel
from core.util import get_encryption_service
from tests import conftest as inference_fixtures


responses_sse = inference_fixtures.responses_sse
chat_completions_sse = inference_fixtures.chat_completions_sse


@pytest.mark.asyncio
@pytest.mark.parametrize(("lane", "rejection"), [
    ("fireworks", None), ("custom", None), ("ollama", None),
    ("perplexity", 400), ("perplexity", 404), ("perplexity", 422), ("perplexity", 500),
    ("perplexity", "budget"), ("perplexity", "crash"), ("perplexity", "stream"),
])
async def test_provider_task_replays_authorized_history_to_the_admitted_endpoint(
    inference_db, monkeypatch, unused_tcp_port, responses_sse, chat_completions_sse, lane, rejection,
):
    db = inference_db
    monkeypatch.setattr(rust_driver.settings, "APP_ENV", "prod")
    monkeypatch.setitem(registry._DRIVER_SPECS, rust_driver.RUST_HARNESS.code, rust_driver.RUST_HARNESS)
    monkeypatch.setattr(facade, "_build_task_run_context", AsyncMock(return_value=AgentRunContext()))
    monkeypatch.setattr(executor_service, "executor_instructions", AsyncMock(return_value=""))
    no_fallback = AsyncMock(side_effect=AssertionError("The Task must retain its admitted provider tool loop."))
    monkeypatch.setattr(rust_driver, "run_rust_task_text", no_fallback)
    monkeypatch.setattr(rust_driver, "run_text_inference", no_fallback)

    protocol_fallback = lane == "perplexity"
    host_transport = lane in {"custom", "ollama"}
    profile = None if host_transport else lane
    provider = await db.scalar(select(LLMProvider).where(LLMProvider.catalog_code == profile)) if profile else None
    if provider is None:
        provider = LLMProvider(name="Synthetic compatible endpoint", catalog_code=profile)
    provider.provider_type = "ollama" if lane == "ollama" else "openai_compatible"
    gateway_path = "/v1" if lane != "ollama" else ""
    provider.base_url = f"http://127.0.0.1:{unused_tcp_port}{gateway_path}"
    provider.api_key = get_encryption_service().encrypt("synthetic-key")
    provider.is_active = True
    model = LLM(provider=provider, code=f"synthetic-model-{uuid4().hex}",
                llm_name="accounts/fireworks/models/synthetic" if lane == "fireworks" else "synthetic-model",
                label="Synthetic model",
                cost_per_input_token=1, cost_per_output_token=2)
    user = UserModel(email="portable-task@example.test", hashed_password="unused")
    db.add_all([model, user])
    await db.flush()
    agent = Agent(code=f"portable-{uuid4().hex}", first_name="Synthetic", last_name="Agent",
                  title=Title(label="Synthetic", gender="F"), user_id=user.id, agent_driver=rust_driver.RUST_HARNESS.code)
    db.add(agent)
    await db.flush()
    skill = await skill_service.get_by_code("galaris")
    await skill_service.set_agent_authorization(skill.id, agent.id, "disabled")
    await sync_integrated_service_connections(agent.id)
    document = await document_service.create_document(
        owner_agent_id=agent.id, title="Portable specimen", content="<p>Synthetic evidence.</p>", task_id=None,
    )
    target = f"document://{document.id}"
    lease = uuid4()
    task = Task(label="Synthetic task", objective=f'<p>Read the name of <a href="{target}">the specimen</a>.</p>',
                status=TaskStatus.EXEC, agent=agent, effort="standard", data={"plan_tools": ["file_info"]},
                lease_token=lease, lease_expires_at=datetime.now(timezone.utc) + timedelta(minutes=5), attempt_count=1)
    db.add(task)
    await db.flush()
    db.add(TaskAttempt(task_id=task.id, attempt_number=1, phase="DISPATCH", data={}, status="CLAIMED",
                       worker_id="synthetic", lease_token=lease))
    await db.commit()
    monkeypatch.setattr(facade, "resolve_execution_model", AsyncMock(return_value=ResolvedModel(
        id=model.id, code=model.code, model_name=model.llm_name, label=model.label, requested_effort="standard",
    )))
    request = await facade.build_run_request(task)
    if protocol_fallback:
        request = replace(request, limits=request.limits.model_copy(update={
            "request_limit": 2 if rejection == "budget" else 3, "tool_call_limit": 1,
        }))
    if rejection == "crash":
        read_rejection = rust_task_loop.read_task_protocol_rejection
        interrupted = False

        async def crash_before_checkpoint(*args):
            nonlocal interrupted
            evidence = await read_rejection(*args)
            if evidence is not None and not interrupted:
                interrupted = True
                raise TimeoutError("Synthetic crash after durable HTTP rejection")
            return evidence

        monkeypatch.setattr(rust_task_loop, "read_task_protocol_rejection", crash_before_checkpoint)

    answer = "<p>The document is Portable specimen.</p>"
    summary = "Check the specimen title."
    calls = []
    paths = []

    async def generation(incoming):
        body = await incoming.json()
        assert incoming.headers["Authorization"] == "Bearer synthetic-key"
        assert body["model"] == model.llm_name
        calls.append(body)
        paths.append(incoming.path)

        if incoming.path.endswith("/chat/completions"):
            # The existing gateway, not the native HTTP subprocess, uses this
            # configured endpoint. Its stream is decoded and executed by Rust.
            assert incoming.headers["Accept"] == ("*/*" if host_transport else "text/event-stream")
            if len(calls) == 1:
                assert "file_info" in {tool["function"]["name"] for tool in body["tools"]}
                wire = chat_completions_sse(model.llm_name, tool=("file_info", "portable-call", json.dumps({"uri": target})))
            else:
                assert len(calls) == (3 if protocol_fallback else 2)
                [assistant] = [entry for entry in body["messages"] if entry["role"] == "assistant"]
                [call] = assistant["tool_calls"]
                [receipt] = [entry for entry in body["messages"] if entry["role"] == "tool"]
                assert call["id"] == receipt["tool_call_id"] == "portable-call"
                assert "Portable specimen" in receipt["content"]
                if protocol_fallback:
                    assert not body.get("tools")  # The definitive rejection spent a physical request.
                    assert not any(private in json.dumps(body) for private in (summary, "opaque-synthetic-state", "remote-function"))
                wire = chat_completions_sse(model.llm_name, text=answer)
            return web.Response(text=wire, content_type="text/event-stream")

        assert incoming.headers["Accept"] == "text/event-stream"
        if not protocol_fallback:
            assert body["store"] is False
        if len(calls) == 1:
            assert "file_info" in {tool["name"] for tool in body["tools"]}
            output = [
                {"id": "remote-reasoning", "type": "reasoning", "encrypted_content": "opaque-synthetic-state",
                 "summary": [{"type": "summary_text", "text": summary}]},
                {"id": "remote-function", "type": "function_call", "status": "completed", "call_id": "portable-call",
                 "name": "file_info", "arguments": json.dumps({"uri": target})},
            ]
        else:
            assert len(calls) == 2
            opaque_fields = {"remote-reasoning", "remote-function", "opaque-synthetic-state"}
            assert not any(field in json.dumps(body) for field in opaque_fields)
            assert any(item.get("role") == "assistant" and summary in item["content"] for item in body["input"])
            [call] = [item for item in body["input"] if item.get("type") == "function_call"]
            assert call == {"type": "function_call", "call_id": "portable-call", "name": "file_info",
                            "arguments": json.dumps({"uri": target})}
            [receipt] = [item for item in body["input"] if item.get("type") == "function_call_output"]
            assert receipt["call_id"] == "portable-call" and "Portable specimen" in receipt["output"]
            if rejection == "stream":
                # HTTP succeeded and the model already emitted a fragment. A
                # malformed or incomplete SSE stream must never switch protocol.
                partial = {"type": "response.output_text.delta", "delta": "A partial answer"}
                return web.Response(text=f"data: {json.dumps(partial)}\n\n", content_type="text/event-stream")
            if protocol_fallback:
                code = rejection if isinstance(rejection, int) else 404
                return web.json_response({"error": {"message": "Synthetic Responses rejection"}}, status=code)
            output = [{"id": "remote-answer", "type": "message", "role": "assistant", "status": "completed",
                       "content": [{"type": "output_text", "text": answer, "annotations": []}]}]
        wire = responses_sse({
            "id": f"synthetic-{len(calls)}", "object": "response", "created_at": 1,
            "status": "completed", "model": model.llm_name, "output": output,
            "usage": {"input_tokens": 12, "output_tokens": 3, "total_tokens": 15},
        }, empty_terminal=True)
        return web.Response(text=wire, content_type="text/event-stream")

    server = web.Application()
    if not host_transport:
        server.router.add_post("/v1/responses", generation)
    if host_transport or protocol_fallback:
        server.router.add_post("/v1/chat/completions", generation)
    runner = web.AppRunner(server)
    await runner.setup()
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        async with asyncio.timeout(30):
            if rejection in {500, "budget", "stream", "crash"}:
                with pytest.raises(HarnessExecutionError) as failed:
                    await facade.run(request)
                assert paths == ["/v1/responses", "/v1/responses"]
                if rejection == "crash":
                    assert "Synthetic crash" in str(failed.value)
                    await db.refresh(task)
                    checkpoint = facade._read_run_checkpoint(task.data)
                    assert checkpoint is not None
                    result = await facade.run(replace(request, resume_checkpoint=checkpoint))
                elif rejection == "stream":
                    await db.refresh(task)
                    checkpoint = facade._read_run_checkpoint(task.data)
                    assert checkpoint is not None
                    with pytest.raises(HarnessExecutionError):
                        await facade.run(replace(request, resume_checkpoint=checkpoint))
                    assert paths == ["/v1/responses", "/v1/responses"]
            else:
                result = await facade.run(request)
            if lane != "fireworks" and rejection not in {500, "budget", "stream", "crash"}:
                await db.refresh(task)
                checkpoint = facade._read_run_checkpoint(task.data)
                assert checkpoint is not None
                resumed = await facade.run(replace(request, resume_checkpoint=checkpoint))
                assert resumed.success and resumed.result == result.result
    finally:
        await runner.cleanup()

    [receipt] = (await db.scalars(select(TaskMcpReceipt).where(TaskMcpReceipt.task_id == task.id))).all()
    assert receipt.tool_name == "file_info" and receipt.acknowledged
    ledger = (await db.scalars(select(LLMCall).where(LLMCall.task_id == task.id).order_by(LLMCall.started_at))).all()
    if rejection in {500, "budget", "stream"}:
        assert len(ledger) == len(calls) == 2
        assert ledger[0].status == "completed" and ledger[1].status == "error"
        no_fallback.assert_not_awaited()
        return
    expected_status = ["completed", "error", "completed"] if protocol_fallback else ["completed", "completed"]
    assert len(calls) == len(expected_status) and [call.status for call in ledger] == expected_status
    if protocol_fallback:
        assert paths == ["/v1/responses", "/v1/responses", "/v1/chat/completions"]
        assert result.metadata["protocol_fallback_status"] == (404 if rejection == "crash" else rejection)
    assert result.success and result.result == answer
    assert result.metadata["llm_call_ids"] == [str(call.id) for call in ledger]
    assert result.usage.requests == len(expected_status) and result.usage.tool_calls == 1
    no_fallback.assert_not_awaited()
