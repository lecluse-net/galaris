"""A configured external client crosses the public Anthropic Messages wire."""

import asyncio
import json
from typing import Any
from uuid import UUID, uuid4

import httpx
import pytest
from aiohttp import web
from sqlalchemy import select, text

from app.llm import LLM, LLMProvider
from app.llm.models import LLMCall, LLMInferenceAttempt, LLMProviderPermit
from app.llm.profile_models import LlmProfile
from app.llm.tests.test_native_responses_gateway_tools import _authorization, _identify, _issue
from core.database import middleware
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.util import get_encryption_service
from main import app


_DIRECT = "/api/llm/anthropic/v1/messages"
_PROFILE = "/api/profile/anthropic/v1/messages"
_MODEL = "claude-sonnet-4-6"
_TEXT = "The synthetic Anthropic record is ready."


def _wire(payload: dict[str, Any]) -> str:
    return f"event: {payload['type']}\ndata: {json.dumps(payload)}\n\n"


def _events(response: httpx.Response) -> list[dict[str, Any]]:
    return [json.loads(line[5:]) for line in response.text.splitlines() if line.startswith("data:")]


@pytest.mark.asyncio
@pytest.mark.parametrize("mode", ["comparison", "disconnect_before_headers", "disconnect_after_fragment", "truncated"])
async def test_anthropic_messages_preserves_the_public_profile_and_owned_receipt(
    inference_db, committed_database, monkeypatch, unused_tcp_port, mode,
):
    monkeypatch.setattr(middleware, "AsyncSessionLocal", committed_database)
    monkeypatch.setattr(settings, "APP_HOST", "http://localhost")
    db = inference_db
    provider = await db.scalar(select(LLMProvider).where(LLMProvider.catalog_code == "anthropic-api"))
    if provider is None:
        provider = LLMProvider(name="Synthetic Anthropic", catalog_code="anthropic-api")
        db.add(provider)
    provider.provider_type = "openai_compatible"
    provider.base_url = f"http://127.0.0.1:{unused_tcp_port}/v1"
    provider.is_active = True
    provider.configuration = {}
    provider.api_key = get_encryption_service().encrypt("synthetic-anthropic-messages-key")
    await db.flush()
    llm = await db.scalar(select(LLM).where(LLM.llm_provider_id == provider.id, LLM.llm_name == _MODEL))
    if llm is None:
        llm = LLM(provider=provider, code=f"anthropic-message-{uuid4().hex}", llm_name=_MODEL, label=_MODEL)
        db.add(llm)
    llm.cost_per_input_token = 2
    llm.cost_per_cached_input_token = 1
    llm.cost_per_output_token = 4
    await db.flush()
    profile = LlmProfile(code="synthetic-anthropic", label="Synthetic Anthropic Messages", text_standard_llm_id=llm.id)
    db.add(profile)
    await db.commit()
    received: list[tuple[str, dict[str, Any]]] = []
    arrived, disconnected, release = asyncio.Event(), asyncio.Event(), asyncio.Event()

    async def compat(incoming: web.Request) -> web.Response:
        body = await incoming.json()
        received.append((incoming.path, body))
        assert body["model"] == _MODEL
        base = {"id":"chatcmpl-synthetic", "object":"chat.completion.chunk", "created":1, "model":_MODEL}
        chunks = [
            {**base, "choices":[{"index":0,"delta":{"role":"assistant"},"finish_reason":None}]},
            {**base, "choices":[{"index":0,"delta":{"content":_TEXT},"finish_reason":None}]},
            {**base, "choices":[{"index":0,"delta":{},"finish_reason":"stop"}]},
            {**base, "choices":[], "usage":{"prompt_tokens":12,"completion_tokens":4,"total_tokens":16,
                "prompt_tokens_details":{"cached_tokens":3}}},
        ]
        return web.Response(text="".join(f"data: {json.dumps(chunk)}\n\n" for chunk in chunks) + "data: [DONE]\n\n",
                            content_type="text/event-stream")

    async def messages(incoming: web.Request) -> web.StreamResponse:
        body = await incoming.json()
        received.append((incoming.path, body))
        assert body["model"] == _MODEL
        assert incoming.headers["anthropic-version"] == "2023-06-01"
        assert incoming.headers["x-api-key"] == "synthetic-anthropic-messages-key"
        assert "Authorization" not in incoming.headers
        assert body["thinking"] == {"type":"disabled"}
        if mode == "disconnect_before_headers":
            arrived.set()
            try:
                await release.wait()
            finally:
                disconnected.set()
        usage = {"input_tokens":7,"cache_read_input_tokens":3,"cache_creation_input_tokens":2,"output_tokens":0}
        frames = [
            {"type":"message_start", "message":{"id":"msg_synthetic", "type":"message", "role":"assistant",
                "model":_MODEL,"content":[],"stop_reason":None,"stop_sequence":None,"usage":usage}},
            {"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}},
            {"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":_TEXT}},
            {"type":"content_block_stop","index":0},
            {"type":"message_delta","delta":{"stop_reason":"end_turn","stop_sequence":None},"usage":{"output_tokens":4}},
            {"type":"message_stop"},
        ]
        if mode == "disconnect_after_fragment":
            response = web.StreamResponse(headers={"Content-Type":"text/event-stream"})
            await response.prepare(incoming)
            await response.write("".join(map(_wire, frames[:3])).encode())
            try:
                await release.wait()
            finally:
                disconnected.set()
            return response
        if mode == "truncated":
            frames.pop()
        return web.Response(text="".join(map(_wire, frames)), content_type="text/event-stream")

    provider_app = web.Application()
    provider_app.router.add_post("/v1/chat/completions", compat)
    provider_app.router.add_post("/v1/messages", messages)
    runner = web.AppRunner(provider_app, handler_cancellation=True)
    await runner.setup()
    body = {"messages":[{"role":"user","content":"Read the synthetic record."}], "max_tokens":128,"stream":True}
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        async with (
            asyncio.timeout(20), _standalone(settings.POSTGRES_DB) as native,
            httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
        ):
            user, jwt = await _authorization(db)
            bearer = await _issue(legacy, jwt, "External Messages client")
            headers = {**bearer,"anthropic-version":"2023-06-01"}
            profile_selector = f"{profile.code}/text/standard"
            assert (await native.post(_PROFILE, headers={"x-api-key":bearer["Authorization"][7:]},
                                      json={**body,"model":profile_selector})).status_code == 401
            calls: list[tuple[UUID, UUID, str]] = []
            if mode == "comparison":
                for path, model in [(_PROFILE, profile_selector), (_DIRECT, llm.code)]:
                    reference = await legacy.post(path, headers=headers, json={**body,"model":model})
                    _identify(reference)
                    assert _TEXT in reference.text
                    current = await native.post(path, headers=headers, json={**body,"model":model})
                    calls.append((*_identify(current), model))
                    events = _events(current)
                    assert _TEXT in current.text and [event["type"] for event in events] == [
                        event["type"] for event in _events(reference)
                    ]
                    assert events[0]["message"]["model"] == model
                    assert events[0]["message"]["usage"]["cache_read_input_tokens"] == 3
                    assert events[-2]["usage"]["output_tokens"] == 4
                assert [path for path, _ in received] == ["/v1/chat/completions", "/v1/messages"] * 2
                for changes, status, error in [
                    ({"model":f"{profile.code}/embedding/default"}, 400, "invalid_request_error"),
                    ({"model":f"{profile.code}/text/high"}, 404, "not_found_error"),
                    ({"tools":[{"name":"inspect_record","input_schema":{"type":"object"}}]}, 501, "api_error"),
                    ({"stream":"maybe"}, 400, "invalid_request_error"),
                ]:
                    rejected = await native.post(_PROFILE, headers=headers, json={**body,"model":profile_selector,**changes})
                    assert rejected.status_code == status and rejected.json()["type"] == "error", rejected.text
                    assert rejected.json()["error"]["type"] == error
                await db.execute(text("UPDATE public.llm_user_budgets SET monthly_limit=0.000001 WHERE user_id=:user"),
                                 {"user":user.id})
                await db.commit()
                budget = await native.post(_PROFILE, headers=headers, json={**body,"model":profile_selector})
                assert budget.status_code == 429 and budget.headers["x-should-retry"] == "false"
                assert budget.json()["error"]["type"] == "rate_limit_error" and len(received) == 4
                _, neighbor_jwt = await _authorization(db)
                neighbor = await _issue(legacy, neighbor_jwt, "Another Anthropic client")
                inference_id, _, _ = calls[0]
                assert (await native.get(f"/api/llm/openai/inferences/{inference_id}", headers=neighbor)).status_code == 404
            elif mode == "truncated":
                response = await native.post(_PROFILE, headers=headers, json={**body,"model":profile_selector})
                calls.append((*_identify(response), profile_selector))
                events = _events(response)
                assert _TEXT in response.text and events[-1]["type"] == "error"
                assert events[-1]["error"]["type"] == "api_error"
                assert not any(event["type"] == "message_stop" for event in events)
            else:
                if mode == "disconnect_before_headers":
                    pending = asyncio.create_task(native.post(_PROFILE, headers=headers, json={**body,"model":profile_selector}))
                    try:
                        await asyncio.wait_for(arrived.wait(), 4)
                        pending.cancel()
                        with pytest.raises(asyncio.CancelledError):
                            await pending
                    finally:
                        if not pending.done():
                            pending.cancel()
                            await asyncio.gather(pending, return_exceptions=True)
                else:
                    async with native.stream("POST", _PROFILE, headers=headers, json={**body,"model":profile_selector}) as response:
                        assert response.status_code == 200
                        async for line in response.aiter_lines():
                            if line.startswith("data:") and _TEXT in line:
                                break
                        else:
                            pytest.fail("Expected a real Anthropic text fragment before disconnecting.")
                await asyncio.wait_for(disconnected.wait(), 5)
                async with asyncio.timeout(5):
                    while True:
                        async with committed_database() as reader:
                            cancelled = await reader.scalar(select(LLMCall).where(
                                LLMCall.llm_id == llm.id, LLMCall.status == "cancelled"))
                            if cancelled is not None:
                                attempt = await reader.get(LLMInferenceAttempt, cancelled.inference_attempt_id)
                                assert attempt is not None
                                calls.append((attempt.inference_id, cancelled.id, profile_selector))
                                break
                        await asyncio.sleep(.02)
            assert len(received) == (4 if mode == "comparison" else 1)

            for inference_id, call_id, public_model in calls:
                status = await native.get(f"/api/llm/openai/inferences/{inference_id}", headers=headers)
                expected_state = {"comparison":"completed","truncated":"failed"}.get(mode, "stopped")
                assert status.status_code == 200 and status.json()["status"] == expected_state, status.text
                assert status.json()["attempts"][0]["call_ids"] == [str(call_id)]
                assert status.json()["request"]["llm_id"] == llm.id
                async with committed_database() as reader:
                    call = await reader.get(LLMCall, call_id)
                    assert call is not None and call.provider_code == "anthropic-api"
                    assert call.requested_model == public_model and call.effective_model == _MODEL
                    assert call.requester_user_id == user.id and call.api_token_label == "External Messages client"
                    assert await reader.get(LLMProviderPermit, call_id) is None
                    if mode == "comparison":
                        assert call.status == "completed" and call.finish_reason == "end_turn"
                        assert (call.input_tokens, call.output_tokens, call.cache_read_tokens, call.cache_write_tokens) == (12, 4, 3, 2)
                        assert call.cost == pytest.approx((7 * 2 + 2 * 2 + 3 + 4 * 4) / 1_000_000)
                    else:
                        assert call.status == ("error" if mode == "truncated" else "cancelled")
                        assert (call.response_text == _TEXT) == (mode != "disconnect_before_headers")
                        if mode == "truncated":
                            assert call.error and not call.raw_response
    finally:
        release.set()
        await runner.cleanup()
