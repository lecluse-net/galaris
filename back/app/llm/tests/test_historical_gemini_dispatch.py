"""Resume unsent V2 conversation decisions saved by the SDK-era worker."""

import asyncio
import json
from uuid import uuid4

import pytest
from aiohttp import web
from sqlalchemy import select

from app.agent.dispatcher import register_dispatcher_output_contracts
from app.connection import Connection
from app.conversation import ConversationRound
from app.llm import LLM, LLMProvider, inference_execution, inference_lifecycle, model_usages
from app.llm.contracts import StructuredInferenceRequest
from app.llm.facade import control_inference, inference_output_spec, read_inference, stream_inference
from app.llm.models import LLMCall
from app.messenger import Room
from core import settings
from core.util import get_encryption_service
from tests import conftest as inference_fixtures
from tests.test_conversation_concurrency import seed_round


chat_completions_sse = inference_fixtures.chat_completions_sse
responses_sse = inference_fixtures.responses_sse


@pytest.mark.asyncio
@pytest.mark.parametrize(("catalog", "outcome"), [
    ("gemini", "valid"), ("gemini", "invalid"),
    ("openrouter", "valid"), ("openrouter", "invalid"), ("openrouter", "partial"),
    ("openai-api", "valid"), ("openai-api", "invalid"), ("openai-api", "partial"),
])
async def test_deferred_dispatch_keeps_its_claim_and_physical_call(
    inference_db, monkeypatch, unused_tcp_port, chat_completions_sse, responses_sse, catalog, outcome,
):
    db = inference_db
    monkeypatch.setattr(settings, "APP_ENV", "prod")
    round_id = await seed_round()
    agent_id = await db.scalar(select(Connection.agent_id).join(Room, Room.connection_id == Connection.id)
                               .join(ConversationRound, ConversationRound.room_id == Room.id)
                               .where(ConversationRound.id == round_id))
    assert agent_id is not None
    provider = await db.scalar(select(LLMProvider).where(LLMProvider.catalog_code == catalog))
    if provider is None:
        provider = LLMProvider(name=f"Synthetic {catalog}", catalog_code=catalog)
        db.add(provider)
    responses = catalog != "gemini"
    prefix = {"openrouter": "/api/v1", "openai-api": "/v1", "gemini": "/v1beta/openai"}[catalog]
    provider.base_url = f"http://127.0.0.1:{unused_tcp_port}{prefix}"
    provider.provider_type = "openai_compatible"
    provider.api_key = get_encryption_service().encrypt("synthetic-key")
    provider.is_active = True
    await db.flush()
    model_name = {
        "openrouter": "deepseek/deepseek-v4.1-flash-1017",
        "openai-api": "gpt-4o-mini",
        "gemini": "gemini-2.5-flash",
    }[catalog]
    llm = await db.scalar(select(LLM).where(LLM.llm_provider_id == provider.id, LLM.llm_name == model_name))
    if llm is None:
        llm = LLM(provider=provider, code=f"dispatch-history-{uuid4().hex}", llm_name=model_name, label="Synthetic model")
        db.add(llm)
    llm.cost_per_input_token = 1
    llm.cost_per_output_token = 2
    await db.commit()
    register_dispatcher_output_contracts()
    request = StructuredInferenceRequest(
        llm_id=llm.id, purpose="agent.dispatch", agent_id=agent_id,
        agent_run_id=uuid4(), conversation_round_id=round_id, model_field=model_usages.DISPATCHER,
        prompt="Répondre au message synthétique.", system_prompt="Return a synthetic route.",
        parameters={"temperature": 0.0, "max_tokens": 256}, request_limit=3, output_retries=0,
        profile_fallback_resolved=True, reasoning_effort=None if catalog == "openai-api" else "low",
        output=inference_output_spec("galaris.dispatcher.conversation/v2", mode="prompted"),
    )
    # Recreate the historical on-disk shape, without running today's admission
    # which already selects the native renderer for fresh requests.
    key = await inference_lifecycle.create(request, inference_id=None, authority=None, prepared=True)
    saved = await read_inference(key)
    assert saved.status == "prepared" and saved.request == request

    requests = []
    provider_open = asyncio.Event()
    finish = asyncio.Event()
    output = ({"route": "END", "effort": "standard", "language": "FR"}
              if outcome == "valid" else {"language": "FR"})
    upstream_cost = 0.0007

    async def generation(incoming):
        body = await incoming.json()
        requests.append(body)
        assert incoming.headers["Authorization"] == "Bearer synthetic-key"
        assert body["stream"] is True and body["model"] == llm.llm_name
        assert body["temperature"] == 0.0 and not body.get("tools")
        if responses:
            assert body["max_output_tokens"] == 256 and "messages" not in body
            assert body["store"] is False and "previous_response_id" not in body
            if catalog == "openai-api":
                assert "reasoning" not in body and "tools" not in body
            else:
                assert body["reasoning"]["effort"] == "low"
            rendered = json.dumps(body["input"], ensure_ascii=False)
            wire = responses_sse({
                "id": "synthetic-reply-response", "object": "response", "model": llm.llm_name,
                "created_at": 1, "status": "completed",
                "output": [{"id": "synthetic-reply-item", "type": "message", "role": "assistant",
                            "status": "completed", "content": [{"type": "output_text", "annotations": [],
                                                               "text": json.dumps(output)}]}],
                "usage": {"input_tokens": 12, "output_tokens": 3, "total_tokens": 15, "cost": upstream_cost},
            })
            if outcome == "partial":
                # The answer began but the supplier never sent a terminal event.
                stop = next(frame for frame in wire.split("\n\n") if '"response.output_text.done"' in frame)
                wire = wire[:wire.index(stop)]
        else:
            assert body["max_tokens"] == 256 and "input" not in body
            rendered = json.dumps(body["messages"], ensure_ascii=False)
            wire = chat_completions_sse(llm.llm_name, text=json.dumps(output))
        assert request.prompt in rendered and "route" in rendered
        first_frame, separator, suffix = wire.partition("\n\n")
        response = web.StreamResponse(headers={"Content-Type": "text/event-stream; charset=utf-8"})
        await response.prepare(incoming)
        await response.write((first_frame + separator).encode())
        provider_open.set()
        await finish.wait()
        await response.write(suffix.encode())
        return response

    async def events():
        return [event async for event in stream_inference(key)]

    server = web.Application()
    server.router.add_post(prefix + ("/responses" if responses else "/chat/completions"), generation)
    runner = web.AppRunner(server, handler_cancellation=True)
    await runner.setup()
    terminal = None
    reached = None
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        async with asyncio.timeout(30):
            await control_inference(key, "start")
            terminal = asyncio.create_task(events())
            reached = asyncio.create_task(provider_open.wait())
            await asyncio.wait({terminal, reached}, return_when=asyncio.FIRST_COMPLETED)
            if not provider_open.is_set():
                failure = (await read_inference(key)).attempts[-1].result
                pytest.fail(str(failure.metadata if failure is not None else failure))
            [running] = (await read_inference(key)).attempts
            assert running.status == "running"
            [call_id] = running.call_ids
            assert await inference_lifecycle.claim(key) is None
            assert len(requests) == 1
            finish.set()
            emitted = await terminal
    finally:
        finish.set()
        for task in (terminal, reached):
            if task is not None and not task.done():
                task.cancel()
                await asyncio.gather(task, return_exceptions=True)
        await inference_execution.stop()
        await runner.cleanup()

    snapshot = await read_inference(key)
    [attempt] = snapshot.attempts
    assert snapshot.request == request and not snapshot.request.rust_generic_output
    assert attempt.id == running.id and attempt.call_ids == [call_id]
    assert attempt.result is not None and emitted[-1].result == attempt.result
    assert sum(event.kind == "result" for event in emitted) == 1
    assert await inference_lifecycle.claim(key) is None
    assert (await read_inference(key)).attempts == snapshot.attempts
    [call] = (await db.scalars(select(LLMCall).where(LLMCall.llm_id == llm.id))).all()
    assert len(requests) == 1 and call.id == call_id and call.inference_attempt_id == attempt.id
    assert (call.conversation_round_id, call.agent_id, call.agent_run_id, call.reasoning_effort) == (
        round_id, agent_id, request.agent_run_id, request.reasoning_effort,
    )
    if outcome == "valid":
        assert snapshot.status == "completed" and call.status == "completed"
        assert attempt.result.structured_output == {**output, "language": "fr"}
        assert attempt.result.metadata.get("inference_backend") == "rust_structured"
        assert attempt.result.metadata["llm_call_ids"] == [str(call_id)]
        assert (attempt.result.usage.input_tokens, attempt.result.usage.output_tokens, attempt.result.usage.requests) == (
            12, 3, 1,
        )
        assert attempt.result.cost == pytest.approx(call.cost)
        if responses:
            assert call.cost == pytest.approx(upstream_cost)
    else:
        assert snapshot.status == "failed" and attempt.result.structured_output is None
        if outcome == "partial":
            assert any(event.message is not None and event.message.content == json.dumps(output) for event in emitted)
