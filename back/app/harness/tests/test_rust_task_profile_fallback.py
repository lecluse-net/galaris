"""Verify that an eligible Task provider refusal switches a durable native lane once."""

import asyncio
import json
from uuid import uuid4

import pytest
from aiohttp import web
from sqlalchemy import select

from app.agent import registry
from app.agent.models import Agent, Title
from app.document import document_service
from app.harness import rust_driver, rust_task_loop
from app.llm import LlmProfile
from app.llm.models import LLMCall
from app.llm.provider_models import LLM, LLMProvider
from app.services import sync_integrated_service_connections
from app.services.models import TaskMcpReceipt
from app.skill import skill_service
from app.task import scheduler
from app.task.models import Task, TaskStatus
from core.params import runtime_settings
from core.user import UserModel
from core.util import get_encryption_service
from tests import conftest as inference_fixtures


chat_completions_sse = inference_fixtures.chat_completions_sse
responses_sse = inference_fixtures.responses_sse


@pytest.mark.asyncio
@pytest.mark.parametrize("eligible, secondary_code, nested", [
    (True, "gemini", None), (False, "gemini", None), (True, "openai-api", None),
    (True, "perplexity", "accepted"), (True, "perplexity", "budget"), (True, "perplexity", "crash"),
    (True, "perplexity", "stream"),
])
async def test_task_fallback_keeps_the_call_ledger_and_never_resubmits_a_settled_answer(
    inference_db, monkeypatch, unused_tcp_port, chat_completions_sse, responses_sse, eligible, secondary_code, nested,
):
    db = inference_db
    monkeypatch.setitem(registry._DRIVER_SPECS, rust_driver.RUST_HARNESS.code, rust_driver.RUST_HARNESS)
    monkeypatch.setattr(rust_driver.settings, "APP_ENV", "prod" if nested else "dev")
    if nested:
        monkeypatch.setattr(runtime_settings, "TASK_AGENT_MAX_REQUESTS", 3 if nested == "budget" else 4)

    async def configure(code: str, model_name: str) -> LLM:
        provider = await db.scalar(select(LLMProvider).where(LLMProvider.catalog_code == code))
        if provider is None:
            provider = LLMProvider(name=f"Synthetic {code}", catalog_code=code)
            db.add(provider)
        provider.base_url = f"http://127.0.0.1:{unused_tcp_port}/v1"
        provider.api_key = get_encryption_service().encrypt(f"synthetic-{code}")
        provider.is_active = True
        model = LLM(provider=provider, code=f"task-fallback-{uuid4().hex}", llm_name=model_name,
                    label=f"Synthetic {model_name}", cost_per_input_token=1, cost_per_output_token=2)
        db.add(model)
        await db.flush()
        return model

    primary = await configure("deepseek", "deepseek-chat")
    secondary = await configure(secondary_code, {
        "openai-api": "gpt-5.4", "gemini": "gemini-2.5-flash", "perplexity": "sonar-pro-synthetic",
    }[secondary_code])
    primary_profile = LlmProfile(label="Synthetic primary", text_standard_llm_id=primary.id)
    backup_profile = LlmProfile(label="Synthetic backup", text_standard_llm_id=secondary.id,
                                text_standard_reasoning_effort="low")
    owner = UserModel(email="task-fallback@example.test", hashed_password="unused")
    role = Title(label="Synthetic task profile role", gender="X")
    db.add_all([owner, role, primary_profile, backup_profile])
    await db.flush()
    agent = Agent(
        code=f"task-fallback-{uuid4().hex}", first_name="Synthetic", last_name="Agent",
        user_id=owner.id, title_id=role.id, agent_driver=rust_driver.RUST_HARNESS.code,
        profile_id=primary_profile.id, fallback_profile_id=backup_profile.id,
    )
    db.add(agent)
    await db.flush()
    await sync_integrated_service_connections(agent.id)
    skill = await skill_service.get_by_code("galaris")
    await skill_service.set_agent_authorization(skill.id, agent.id, "disabled")
    cross = secondary_code != "gemini"
    uri = None
    title = "Synthetic fallback specimen"
    objective = "<p>Return the synthetic answer.</p>"
    data = {}
    if cross:
        document = await document_service.create_document(
            owner_agent_id=agent.id, title=title, content="<p>Synthetic evidence.</p>", task_id=None,
        )
        uri = f"document://{document.id}"
        objective = f'<p>Read the metadata of <a href="{uri}">the synthetic specimen</a>.</p>'
        data = {"plan_tools": ["file_info"]}
    task = Task(label="Synthetic profile fallback", objective=objective, data=data,
                status=TaskStatus.DISPATCH, forced_route="EXEC", forced_effort="standard",
                agent=agent, requester_user_id=owner.id)
    db.add(task)
    await db.commit()

    answer = "<p>The synthetic answer.</p>"
    received = []
    paths = []
    private = "Synthetic private reasoning stays with the primary."
    call_id = "synthetic-fallback-read"
    expected_models = ([primary.llm_name] * (2 if cross else 1)) + [secondary.llm_name]
    succeeds = eligible and nested not in {"budget", "stream"}
    if nested and succeeds:
        expected_models.append(secondary.llm_name)

    async def provider(request):
        body = await request.json()
        model = body["model"]
        received.append(model)
        paths.append(request.path)
        assert body["stream"] is True
        if not cross:
            assert not body.get("tools")
        if model == primary.llm_name:
            assert request.headers.get("Authorization") == "Bearer synthetic-deepseek"
            if cross and len(received) == 1:
                assert {item["function"]["name"] for item in body["tools"]} == {"file_info"}
                wire = chat_completions_sse(
                    model, tool=("file_info", call_id, json.dumps({"uri": uri})), reasoning=private,
                )
                return web.Response(text=wire, content_type="text/event-stream")
            return web.json_response({"error": {"message": "Synthetic provider refuses."}},
                                     status=503 if eligible else 400)
        assert model == secondary.llm_name
        assert request.headers.get("Authorization") == f"Bearer synthetic-{secondary_code}"
        if nested and request.path == "/v1/chat/completions":
            assert request.headers["Accept"] == "text/event-stream"
            assert "input" not in body and not body.get("tools")
            [assistant] = [item for item in body["messages"] if item.get("role") == "assistant"]
            [call] = assistant["tool_calls"]
            [receipt] = [item for item in body["messages"] if item.get("role") == "tool"]
            assert call["id"] == receipt["tool_call_id"] == call_id
            assert title in receipt["content"] and private not in json.dumps(body)
            return web.Response(text=chat_completions_sse(model, text=answer), content_type="text/event-stream")
        if cross:
            assert request.path == "/v1/responses" and "messages" not in body
            if not nested:
                assert body["reasoning"]["effort"] == "low"
            request_items = body["input"]
            [call] = [item for item in request_items if item.get("type") == "function_call"]
            [receipt] = [item for item in request_items if item.get("type") == "function_call_output"]
            assert call["name"] == "file_info" and call["call_id"] == receipt["call_id"] == call_id
            assert title in receipt["output"] and private not in json.dumps(request_items)
            if nested:
                assert request.headers["Accept"] == "text/event-stream"
                if nested == "budget":
                    assert not body.get("tools")
                if nested == "stream":
                    partial = {"type": "response.output_text.delta", "delta": "A partial synthetic answer."}
                    return web.Response(text=f"data: {json.dumps(partial)}\n\n", content_type="text/event-stream")
                return web.json_response({"error": {"message": "Synthetic Responses rejection."}}, status=404)
            wire = responses_sse({
                "id": "synthetic-fallback-response", "object": "response", "created_at": 1,
                "status": "completed", "model": model,
                "output": [{"id": "answer", "type": "message", "role": "assistant", "status": "completed",
                            "content": [{"type": "output_text", "annotations": [], "text": answer}]}],
                "usage": {"input_tokens": 12, "output_tokens": 3, "total_tokens": 15},
            }, empty_terminal=True)
            return web.Response(text=wire, content_type="text/event-stream")
        assert body["reasoning_effort"] == "low"
        return web.Response(text=chat_completions_sse(model, text=answer), content_type="text/event-stream")

    async def run_task() -> None:
        claim = await scheduler._claim_specific(task.id, priority=0)
        assert claim is not None
        await scheduler._run_claimed_action(claim[0], claim[1], claim[-1])

    settled = asyncio.Event()
    proved = asyncio.Event()
    relay = rust_task_loop.relay_native_turn

    async def hold_secondary(*args, **kwargs):
        outcome = await relay(*args, **kwargs)
        call = args[1]
        if call.llm_id == secondary.id and not kwargs["replay"]:
            settled.set()
            await asyncio.Future()
        return outcome

    if nested == "crash":
        read_rejection = rust_task_loop.read_task_protocol_rejection

        async def hold_rejection(*args, **kwargs):
            evidence = await read_rejection(*args, **kwargs)
            if kwargs.get("model") and evidence is not None and not proved.is_set():
                proved.set()
                await asyncio.Future()
            return evidence

        monkeypatch.setattr(rust_task_loop, "read_task_protocol_rejection", hold_rejection)
    if succeeds:
        monkeypatch.setattr(rust_task_loop, "relay_native_turn", hold_secondary)

    async def interrupt_after(reached_boundary, models) -> None:
        running = asyncio.create_task(run_task())
        reached = asyncio.create_task(reached_boundary.wait())
        try:
            await asyncio.wait({running, reached}, return_when=asyncio.FIRST_COMPLETED)
            await db.refresh(task)
            assert reached_boundary.is_set(), (task.last_error, task.get_execution_result())
            assert received == models
        finally:
            reached.cancel()
            running.cancel()
            await asyncio.gather(reached, running, return_exceptions=True)

    server = web.Application()
    server.router.add_post("/v1/chat/completions", provider)
    server.router.add_post("/v1/responses", provider)
    runner = web.AppRunner(server, handler_cancellation=True)
    await runner.setup()
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        async with asyncio.timeout(25):
            if nested == "crash":
                await interrupt_after(proved, expected_models[:-1])
            if succeeds:
                await interrupt_after(settled, expected_models)
            await run_task()
    finally:
        await runner.cleanup()

    await db.refresh(task)
    ledger = (await db.scalars(select(LLMCall).where(LLMCall.task_id == task.id).order_by(LLMCall.started_at))).all()
    refused = ledger[1 if cross else 0]
    assert refused.llm_id == primary.id and refused.status == "error"
    if nested:
        assert received == expected_models
        assert paths == ["/v1/chat/completions", "/v1/chat/completions", "/v1/responses"] + (
            ["/v1/chat/completions"] if succeeds else []
        )
        assert [row.status for row in ledger] == ["completed", "error", "error"] + (["completed"] if succeeds else [])
        assert all(
            row.llm_id == secondary.id and row.fallback_profile_id == backup_profile.id
            and row.fallback_from_llm_id == primary.id and row.fallback_reason
            for row in ledger[2:]
        )
    if succeeds:
        assert received == expected_models
        assert task.status is TaskStatus.SUCCESS and len(ledger) == len(expected_models)
        second = ledger[-1]
        assert second.llm_id == secondary.id and second.status == "completed"
        assert second.fallback_profile_id == backup_profile.id and second.fallback_from_llm_id == primary.id
        assert second.fallback_reason
        result = task.get_execution_result()
        assert result is not None and result.result == answer
        assert result.metadata["llm_call_ids"] == [str(call.id) for call in ledger]
        if nested:
            assert result.metadata["secondary_protocol_fallback_status"] == 404
            assert result.usage.requests == 4 and result.usage.tool_calls == 1
        if cross:
            [tool] = (await db.scalars(select(TaskMcpReceipt).where(TaskMcpReceipt.task_id == task.id))).all()
            assert tool.tool_name == "file_info" and tool.acknowledged
    else:
        assert received == (expected_models if nested else [primary.llm_name])
        # A scheduler retry can be pending. This run must neither report
        # success nor send the non-eligible failure to the backup provider.
        assert task.status is not TaskStatus.SUCCESS and task.last_error and len(ledger) == (3 if nested else 1)
