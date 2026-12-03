"""Anthropic Messages JSON uses one physical, non-streaming provider request."""

import asyncio
import base64
import json
from uuid import UUID, uuid4

import httpx
import pytest
from aiohttp import web
from sqlalchemy import select

from app.llm import LLM, LLMProvider
from app.llm.models import LLMCall, LLMCallEvent, LLMInference, LLMInferenceAttempt, LLMProviderPermit
from app.llm.profile_models import LlmProfile
from app.llm.tests.test_native_anthropic_messages_gateway import _DIRECT, _MODEL, _PROFILE
from app.llm.tests.test_native_anthropic_tool_gateway import (
    _ANSWER,
    _ARGUMENTS,
    _CHOICE,
    _DECOY,
    _DECLARATION,
    _FORCED,
    _NAME,
    _PROMPT,
    _RESULT,
    _TOOL_ID,
    _TOOL_RESULT,
    _TOOL_USE,
)
from app.llm.tests.test_native_responses_gateway_tools import _authorization, _identify
from core.database import middleware
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.util import get_encryption_service
from main import app


_TEXT_BLOCK = {"type": "text", "text": _ANSWER}
_BEFORE_TOOL = "I need the client’s record to continue."
_TOOL_BLOCKS = [{"type": "text", "text": _BEFORE_TOOL}, _TOOL_USE]
_USAGE = {"input_tokens": 7, "cache_read_input_tokens": 3, "cache_creation_input_tokens": 2, "output_tokens": 4}


@pytest.mark.asyncio
@pytest.mark.parametrize("mode", [
    "text", "exchange", "forced_exchange", "truncated", "oversized", "wrong_type", "wrong_tool",
    "wrong_forced_tool", "ignored_force", "parallel_output", "wrong_stop", "disconnect",
])
async def test_anthropic_json_messages_and_physical_receipts(
    inference_db, committed_database, monkeypatch, unused_tcp_port, mode,
):
    monkeypatch.setattr(middleware, "AsyncSessionLocal", committed_database)
    monkeypatch.setattr(settings, "APP_HOST", "http://localhost")
    db = inference_db
    provider = await db.scalar(select(LLMProvider).where(LLMProvider.catalog_code == "anthropic-api"))
    if provider is None:
        provider = LLMProvider(name="Synthetic Anthropic JSON", catalog_code="anthropic-api")
        db.add(provider)
    provider.provider_type = "openai_compatible"
    provider.base_url = f"http://127.0.0.1:{unused_tcp_port}/v1"
    provider.is_active = True
    provider.configuration = {}
    provider.api_key = get_encryption_service().encrypt("synthetic-anthropic-json-key")
    await db.flush()
    llm = await db.scalar(select(LLM).where(LLM.llm_provider_id == provider.id, LLM.llm_name == _MODEL))
    if llm is None:
        llm = LLM(provider=provider, code=f"anthropic-json-{uuid4().hex}", llm_name=_MODEL, label=_MODEL)
        db.add(llm)
    llm.cost_per_input_token = 2
    llm.cost_per_cached_input_token = 1
    llm.cost_per_output_token = 4
    await db.flush()
    profile = LlmProfile(code="synthetic-anthropic-json", label="Synthetic Anthropic JSON", text_standard_llm_id=llm.id)
    db.add(profile)
    await db.commit()
    received: list[str] = []
    posted, disconnected, release = asyncio.Event(), asyncio.Event(), asyncio.Event()
    force = mode in {"forced_exchange", "wrong_forced_tool", "ignored_force", "parallel_output"}
    exchange = mode in {"exchange", "forced_exchange"}
    has_tools = exchange or force or mode == "wrong_tool"
    declarations = [_DECOY, _DECLARATION] if force else [_DECLARATION]
    tool_blocks = [_TOOL_USE] if force else _TOOL_BLOCKS

    async def compat(request: web.Request) -> web.Response:
        body = await request.json()
        received.append(request.path)
        assert body.get("stream", False) is False
        message = {"role": "assistant", "content": _ANSWER}
        finish = "stop"
        if "tools" in body:
            assert [(tool["type"], tool["function"]["name"], tool["function"]["parameters"]) for tool in body["tools"]] == [
                ("function", value["name"], value["input_schema"]) for value in declarations
            ]
            assert body["parallel_tool_calls"] is False
            assert body["tool_choice"] == (
                {"type": "function", "function": {"name": _NAME}}
                if force and body["messages"][-1]["role"] != "tool" else "auto"
            )
            if body["messages"][-1]["role"] == "tool":
                assert body["messages"][-1]["tool_call_id"] == _TOOL_ID
                assert body["messages"][-1]["content"] == f"[tool_error] {_RESULT}"
            else:
                message = {"role": "assistant", "content": None if force else _BEFORE_TOOL, "tool_calls": [
                    {"id": _TOOL_ID, "type": "function",
                     "function": {"name": _NAME, "arguments": json.dumps(_ARGUMENTS, ensure_ascii=False)}},
                ]}
                finish = "tool_calls"
        return web.json_response({
            "id": "chatcmpl_synthetic_json", "object": "chat.completion", "created": 1, "model": _MODEL,
            "choices": [{"index": 0, "message": message, "finish_reason": finish}],
            "usage": {"prompt_tokens": 12, "completion_tokens": 4, "total_tokens": 16,
                      "prompt_tokens_details": {"cached_tokens": 3}},
        })

    async def messages(request: web.Request) -> web.StreamResponse:
        body = await request.json()
        received.append(request.path)
        assert request.headers["x-api-key"] == "synthetic-anthropic-json-key"
        assert request.headers["anthropic-version"] == "2023-06-01" and "Authorization" not in request.headers
        assert request.headers["accept"] == "application/json"
        assert body["stream"] is False and body["model"] == _MODEL and body["thinking"] == {"type": "disabled"}
        content, stop = [_TEXT_BLOCK], "end_turn"
        if has_tools:
            assert body["tools"] == declarations
            assert body["tool_choice"] == (_FORCED if force and len(body["messages"]) == 1 else _CHOICE)
            if len(body["messages"]) > 1:
                assert body["messages"] == [_PROMPT, {"role": "assistant", "content": tool_blocks},
                    {"role": "user", "content": [_TOOL_RESULT]}]
            elif mode != "ignored_force":
                content, stop = tool_blocks, "tool_use"
                if mode == "wrong_tool":
                    content = [{**_TOOL_USE, "name": "undeclared_synthetic_tool"}]
                elif mode == "wrong_forced_tool":
                    content = [{**_TOOL_USE, "name": _DECOY["name"]}]
                elif mode == "parallel_output":
                    content = [_TOOL_USE, {**_TOOL_USE, "id": "toolu_serial_violation"}]
        else:
            assert "tools" not in body and "tool_choice" not in body
        reply = {
            "id": "msg_synthetic_json_receipt", "type": "message", "role": "assistant", "model": _MODEL,
            "content": [{**block, "citations": None} if block["type"] == "text" else block for block in content],
            "stop_reason": "tool_use" if mode == "wrong_stop" else stop, "stop_sequence": None, "usage": _USAGE,
        }
        if mode == "disconnect":
            response = web.StreamResponse(headers={"Content-Type": "application/json"})
            await response.prepare(request)
            await response.write(b'{"type":"message","role":"assistant",')
            posted.set()
            try:
                await release.wait()
            finally:
                disconnected.set()
            return response
        if mode == "truncated":
            return web.Response(body=json.dumps(reply).encode()[:-1], content_type="application/json")
        if mode == "oversized":
            response = web.StreamResponse(headers={"Content-Type": "application/json"})
            await response.prepare(request)
            try:
                # Do not advertise Content-Length. The cumulative body limit
                # must reject even legal JSON whitespace in chunked transfer.
                for _ in range(16):
                    await response.write(b" " * (64 * 1024))
                await response.write(json.dumps(reply).encode())
            except ConnectionResetError:
                pass
            return response
        if mode == "wrong_type":
            return web.Response(body=json.dumps(reply).encode(), content_type="text/event-stream")
        return web.json_response(reply, headers={"request-id": "req_synthetic_json"})

    upstream = web.Application()
    upstream.router.add_post("/v1/chat/completions", compat)
    upstream.router.add_post("/v1/messages", messages)
    runner = web.AppRunner(upstream, handler_cancellation=True)
    await runner.setup()
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        async with (
            asyncio.timeout(18), _standalone(settings.POSTGRES_DB) as native,
            httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
        ):
            owner, jwt = await _authorization(db)
            browser = {"Authorization": f"Bearer {jwt}"}
            issued = await legacy.post("/api/auth/me/tokens", headers=browser, json={"label": "Synthetic Anthropic JSON client"})
            assert issued.status_code == 201, issued.text
            token = issued.json()
            headers = {"Authorization": f"Bearer {token['token']}", "anthropic-version": "2023-06-01"}
            public = f"{profile.code}/text/standard"
            body = {"model": public, "messages": [_PROMPT], "max_tokens": 128}
            if has_tools:
                body.update({"tools": declarations, "tool_choice": _FORCED if force else _CHOICE, "stream": False})
            evidence = []
            if mode == "text" or exchange:
                unauthenticated = await native.post(_PROFILE, json=body)
                assert unauthenticated.status_code == 401
                for step in range(2 if exchange else 1):
                    route, selector, request = _PROFILE, public, body
                    if step == 1:
                        route, selector = _DIRECT, llm.code
                        request = {**body, "model": selector, "tool_choice": _CHOICE, "messages": [
                            _PROMPT, {"role": "assistant", "content": returned}, {"role": "user", "content": [_TOOL_RESULT]},
                        ]}
                        del request["stream"]
                    reference = await legacy.post(route, headers=headers, json=request)
                    stop = "tool_use" if exchange and step == 0 else "end_turn"
                    blocks = tool_blocks if stop == "tool_use" else [_TEXT_BLOCK]
                    assert reference.status_code == 200 and reference.headers["content-type"] == "application/json", reference.text
                    assert reference.json()["content"] == blocks and reference.json()["stop_reason"] == stop, reference.text
                    current = await native.post(route, headers=headers, json=request)
                    inference_id, call_id = _identify(current)
                    reply = current.json()
                    assert current.headers["content-type"] == "application/json"
                    assert {key: reply[key] for key in ("type", "role", "model", "content", "stop_reason", "stop_sequence")} == {
                        "type": "message", "role": "assistant", "model": selector, "content": blocks,
                        "stop_reason": stop, "stop_sequence": None,
                    }
                    assert reply["usage"] == _USAGE and reply["id"] == "msg_synthetic_json_receipt"
                    if stop == "tool_use":
                        returned = reply["content"]
                    evidence.append((inference_id, call_id, stop, blocks))
                assert received == ["/v1/chat/completions", "/v1/messages"] * len(evidence)
            elif mode == "disconnect":
                waiting = asyncio.create_task(native.post(_PROFILE, headers=headers, json=body))
                try:
                    await asyncio.wait_for(posted.wait(), 4)
                    assert not waiting.done(), "JSON headers must not become public before a complete receipt."
                finally:
                    waiting.cancel()
                    with pytest.raises(asyncio.CancelledError):
                        await waiting
                await asyncio.wait_for(disconnected.wait(), 4)
                async with asyncio.timeout(5):
                    while not evidence:
                        async with committed_database() as reader:
                            call = await reader.scalar(select(LLMCall).where(
                                LLMCall.llm_id == llm.id, LLMCall.status == "cancelled"))
                            if call is not None:
                                attempt = await reader.get(LLMInferenceAttempt, call.inference_attempt_id)
                                assert attempt is not None
                                evidence.append((attempt.inference_id, call.id, None, None))
                        await asyncio.sleep(.025)
            else:
                current = await native.post(_PROFILE, headers=headers, json=body)
                assert current.status_code == 502 and current.json()["error"]["type"] == "api_error", current.text
                assert current.headers["content-type"] == "application/json"
                assert "undeclared_synthetic_tool" not in current.text
                assert _DECOY["name"] not in current.text and "toolu_serial_violation" not in current.text
                evidence.append((UUID(current.headers["x-galaris-inference-id"]),
                                 UUID(current.headers["x-galaris-llm-call-id"]), None, None))
            if mode != "text" and not exchange:
                assert received == ["/v1/messages"]
            for inference_id, call_id, stop, blocks in evidence:
                status = "completed" if stop else "stopped" if mode == "disconnect" else "failed"
                overview = await native.get(f"/api/llm/openai/inferences/{inference_id}", headers=headers)
                assert overview.status_code == 200 and overview.json()["status"] == status, overview.text
                assert overview.json()["attempts"][0]["call_ids"] == [str(call_id)]
                async with committed_database() as reader:
                    inference = await reader.get(LLMInference, inference_id)
                    call = await reader.get(LLMCall, call_id)
                    assert inference is not None and inference.request["body"]["stream"] is False
                    assert call is not None and not call.stream
                    assert call.provider_code == "anthropic-api" and call.requester_user_id == owner.id
                    assert await reader.get(LLMProviderPermit, call_id) is None
                    if stop:
                        assert call.status == "completed" and call.finish_reason == stop
                        assert (call.input_tokens, call.output_tokens, call.cache_read_tokens, call.cache_write_tokens) == (12, 4, 3, 2)
                        assert call.cost == pytest.approx((7 * 2 + 2 * 2 + 3 + 4 * 4) / 1_000_000)
                        raw = json.loads(call.raw_response)
                        assert raw["content"] == [
                            {**block, "citations": None} if block["type"] == "text" else block for block in blocks
                        ]
                        assert raw["model"] == _MODEL and raw["usage"] == _USAGE
                        assert call.upstream_request_id == raw["id"] == "msg_synthetic_json_receipt"
                        history = (await reader.scalars(select(LLMCallEvent.payload).where(
                            LLMCallEvent.call_id == call_id).order_by(LLMCallEvent.sequence))).all()
                        wire = [event["wire"] for event in history if event["kind"] == "wire"]
                        assert [event["phase"] for event in wire] == ["headers", "body"]
                        assert wire[0]["stream"] is False and wire[0]["headers"]["content-type"] == "application/json"
                        assert json.loads(base64.b64decode(wire[1]["data"]))["content"] == blocks
                        if stop == "tool_use":
                            [requested] = call.tool_calls
                            assert (requested["id"], requested["name"], requested["arguments"]) == (_TOOL_ID, _NAME, _ARGUMENTS)
                            assert requested["status"] == "requested" and not requested.get("completed_at")
                        else:
                            assert not call.tool_calls
                    else:
                        assert call.status == ("cancelled" if mode == "disconnect" else "error")
                        assert not call.tool_calls and not call.raw_response
            if mode == "text" or exchange:
                revoked = await legacy.delete(f"/api/auth/me/tokens/{token['id']}", headers=browser)
                assert revoked.status_code == 204, revoked.text
                denied = await native.post(_PROFILE, headers=headers, json=body)
                assert denied.status_code == 401 and len(received) == len(evidence) * 2
    finally:
        release.set()
        await runner.cleanup()
