"""Stateless client-side Anthropic tool exchange over the real gateway wire."""

import asyncio
import json
from uuid import uuid4

import httpx
import pytest
from aiohttp import web
from sqlalchemy import select

from app.llm import LLM, LLMProvider
from app.llm.models import LLMCall, LLMInferenceAttempt, LLMProviderPermit
from app.llm.profile_models import LlmProfile
from app.llm.tests.test_native_anthropic_messages_gateway import _DIRECT, _MODEL, _PROFILE, _events, _wire
from app.llm.tests.test_native_responses_gateway_tools import _authorization, _identify, _issue
from core.database import middleware
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.util import get_encryption_service
from main import app


_NAME = "synthetic_record"
_TOOL_ID = "toolu_synthetic_record"
_ARGUMENTS = {"key": "été"}
_RESULT = "The requested synthetic record does not exist."
_ANSWER = "The client reported an absent record."
_DECLARATION = {"name": _NAME, "description": "Read a synthetic record.",
                "input_schema": {"type": "object", "properties": {"key": {"type": "string"}}, "required": ["key"]}}
_DECOY = {**_DECLARATION, "name": "synthetic_other_record"}
_CHOICE = {"type": "auto", "disable_parallel_tool_use": True}
_FORCED = {"type": "tool", "name": _NAME, "disable_parallel_tool_use": True}
_PROMPT = {"role": "user", "content": "Check the synthetic record."}
_TOOL_USE = {"type": "tool_use", "name": _NAME, "id": _TOOL_ID, "input": _ARGUMENTS}
_TOOL_RESULT = {"type": "tool_result", "tool_use_id": _TOOL_ID,
                "content": [{"type": "text", "text": _RESULT}], "is_error": True}


def _blocks(response):
    events = _events(response)
    blocks, fragments = [], []
    for event in events:
        if event["type"] == "content_block_start":
            assert event["index"] == len(blocks)
            blocks.append(event["content_block"])
            fragments.append("")
        elif event["type"] == "content_block_delta":
            index = event["index"]
            delta = event["delta"]
            if delta["type"] == "input_json_delta":
                fragments[index] += delta["partial_json"]
            else:
                blocks[index]["text"] += delta["text"]
        elif event["type"] == "content_block_stop" and fragments[event["index"]]:
            blocks[event["index"]]["input"] = json.loads(fragments[event["index"]])
    return blocks, events


@pytest.mark.asyncio
@pytest.mark.parametrize("mode", [
    "exchange", "forced_exchange", "incomplete_arguments", "undeclared_provider_tool",
    "wrong_forced_tool", "ignored_force", "parallel_output", "disconnect_after_arguments",
])
async def test_anthropic_client_tool_history_and_physical_receipts(
    inference_db, committed_database, monkeypatch, unused_tcp_port, mode,
):
    monkeypatch.setattr(middleware, "AsyncSessionLocal", committed_database)
    monkeypatch.setattr(settings, "APP_HOST", "http://localhost")
    db = inference_db
    provider = await db.scalar(select(LLMProvider).where(LLMProvider.catalog_code == "anthropic-api"))
    if provider is None:
        provider = LLMProvider(name="Synthetic Anthropic native tools", catalog_code="anthropic-api")
        db.add(provider)
    provider.provider_type = "openai_compatible"
    provider.base_url = f"http://127.0.0.1:{unused_tcp_port}/v1"
    provider.is_active = True
    provider.configuration = {}
    provider.api_key = get_encryption_service().encrypt("synthetic-anthropic-client-tools")
    await db.flush()
    llm = await db.scalar(select(LLM).where(LLM.llm_provider_id == provider.id, LLM.llm_name == _MODEL))
    if llm is None:
        llm = LLM(provider=provider, code=f"anthropic-tools-{uuid4().hex}", llm_name=_MODEL, label=_MODEL)
        db.add(llm)
    llm.cost_per_input_token = 2
    llm.cost_per_cached_input_token = 1
    llm.cost_per_output_token = 4
    await db.flush()
    profile = LlmProfile(code="synthetic-anthropic-tools", label="Synthetic Anthropic tools", text_standard_llm_id=llm.id)
    db.add(profile)
    await db.commit()
    received = []
    oracle_id = None
    disconnected, release = asyncio.Event(), asyncio.Event()
    force = mode in {"forced_exchange", "wrong_forced_tool", "ignored_force", "parallel_output"}
    exchange = mode in {"exchange", "forced_exchange"}
    declarations = [_DECOY, _DECLARATION] if force else [_DECLARATION]

    async def compat(request):
        body = await request.json()
        received.append(request.path)
        tail = body["messages"][-1]
        assert [(tool["type"], tool["function"]["name"], tool["function"]["parameters"]) for tool in body["tools"]] == [
            ("function", value["name"], value["input_schema"]) for value in declarations
        ]
        assert body["parallel_tool_calls"] is False
        assert body["tool_choice"] == (
            {"type": "function", "function": {"name": _NAME}} if force and tail["role"] != "tool" else "auto"
        )
        if tail["role"] == "tool":
            assert oracle_id and tail["tool_call_id"] == oracle_id and tail["content"] == f"[tool_error] {_RESULT}"
            assert body["messages"][-2]["tool_calls"][0]["id"] == oracle_id
            delta, finish = {"content": _ANSWER}, "stop"
        else:
            delta, finish = {"tool_calls": [{"index": 0, "id": _TOOL_ID, "type": "function",
                "function": {"name": _NAME, "arguments": json.dumps(_ARGUMENTS, ensure_ascii=False)}}]}, "tool_calls"
        stub = {"id": "chatcmpl-anthropic-tool-oracle", "object": "chat.completion.chunk", "created": 1, "model": _MODEL}
        chunks = [
            {**stub, "choices": [{"index": 0, "delta": delta, "finish_reason": None}]},
            {**stub, "choices": [{"index": 0, "delta": {}, "finish_reason": finish}]},
            {**stub, "choices": [], "usage": {"prompt_tokens": 12, "completion_tokens": 4, "total_tokens": 16,
                "prompt_tokens_details": {"cached_tokens": 3}}},
        ]
        return web.Response(text="".join(f"data: {json.dumps(chunk)}\n\n" for chunk in chunks) + "data: [DONE]\n\n",
                            content_type="text/event-stream")

    async def messages(request):
        body = await request.json()
        received.append(request.path)
        assert request.headers["x-api-key"] == "synthetic-anthropic-client-tools"
        assert request.headers["anthropic-version"] == "2023-06-01" and "Authorization" not in request.headers
        assert body["model"] == _MODEL and body["thinking"] == {"type": "disabled"} and body["stream"] is True
        continued = len(body["messages"]) > 1
        assert body["tools"] == declarations
        assert body["tool_choice"] == (_FORCED if force and not continued else _CHOICE)
        if continued:
            assert body["messages"] == [_PROMPT, {"role": "assistant", "content": [_TOOL_USE]},
                {"role": "user", "content": [_TOOL_RESULT]}]
        usage = {"input_tokens": 7, "cache_read_input_tokens": 3, "cache_creation_input_tokens": 2, "output_tokens": 0}
        frames = [
            {"type": "message_start", "message": {"id": "msg_anthropic_tool_real_stub", "type": "message",
             "role": "assistant", "model": _MODEL, "content": [], "stop_reason": None, "stop_sequence": None, "usage": usage}},
        ]
        if continued or mode == "ignored_force":
            frames += [
                {"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}},
                {"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": _ANSWER}},
            ]
        else:
            tail = 'té"}' if mode != "incomplete_arguments" else 'té"'
            tool = {**_TOOL_USE, "input": {}}
            if mode == "undeclared_provider_tool":
                tool["name"] = "synthetic_other_tool"
            if mode == "wrong_forced_tool":
                tool["name"] = _DECOY["name"]
            frames += [
                {"type": "content_block_start", "index": 0, "content_block": tool},
                *[{"type": "content_block_delta", "index": 0, "delta": {"type": "input_json_delta", "partial_json": part}}
                  for part in ('{"key":"é', tail)],
            ]
        frames.append({"type": "content_block_stop", "index": 0})
        if mode == "parallel_output":
            frames += [
                {"type": "content_block_start", "index": 1, "content_block": {
                    **_TOOL_USE, "id": "toolu_serial_violation",
                }},
                {"type": "content_block_stop", "index": 1},
            ]
        frames += [
            {"type": "message_delta", "delta": {"stop_reason": "end_turn" if continued or mode == "ignored_force" else "tool_use",
             "stop_sequence": None},
             "usage": {"output_tokens": 4}},
            {"type": "message_stop"},
        ]
        if mode == "disconnect_after_arguments":
            response = web.StreamResponse(headers={"Content-Type": "text/event-stream"})
            await response.prepare(request)
            await response.write("".join(map(_wire, frames[:3])).encode())
            try:
                await release.wait()
            finally:
                disconnected.set()
            return response
        return web.Response(text="".join(map(_wire, frames)), content_type="text/event-stream")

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
            bearer = await _issue(legacy, jwt, "Synthetic Anthropic client")
            headers = {**bearer, "anthropic-version": "2023-06-01"}
            public = f"{profile.code}/text/standard"
            body = {"model": public, "messages": [_PROMPT], "tools": declarations, "tool_choice": _FORCED if force else _CHOICE,
                    "max_tokens": 128, "stream": True}
            receipt_ids = []
            if exchange:
                denied = await native.post(_PROFILE, json=body)
                assert denied.status_code == 401 and denied.json()["type"] == "error"
                reference = await legacy.post(_PROFILE, headers=headers, json=body)
                expected, expected_events = _blocks(reference)
                [legacy_tool] = expected
                oracle_id = legacy_tool["id"]
                assert oracle_id.startswith("toolu_") and {**legacy_tool, "id": _TOOL_ID} == _TOOL_USE
                assert expected_events[-2]["delta"]["stop_reason"] == "tool_use"
                current = await native.post(_PROFILE, headers=headers, json=body)
                receipt_ids.append(_identify(current))
                blocks, events = _blocks(current)
                assert blocks == [_TOOL_USE]
                assert [event["type"] for event in events] == [
                    "message_start", "content_block_start", "content_block_delta", "content_block_delta",
                    "content_block_stop", "message_delta", "message_stop",
                ]
                assert events[0]["message"]["model"] == public and events[-2]["delta"]["stop_reason"] == "tool_use"
                follow = {**body, "tool_choice": _CHOICE, "messages": [_PROMPT, {"role": "assistant", "content": blocks},
                    {"role": "user", "content": [_TOOL_RESULT]}]}
                reference = await legacy.post(_PROFILE, headers=headers, json={**follow, "messages": [
                    _PROMPT, {"role": "assistant", "content": expected},
                    {"role": "user", "content": [{**_TOOL_RESULT, "tool_use_id": oracle_id}]},
                ]})
                assert _blocks(reference)[0] == [{"type": "text", "text": _ANSWER}]
                # The Anthropic wire is stateless. The history is not a
                # Galaris capability and needs no gateway-side tool action.
                current = await native.post(_DIRECT, headers={**headers, "Authorization": f"Bearer {jwt}"},
                                            json={**follow, "model": llm.code})
                receipt_ids.append(_identify(current))
                blocks, events = _blocks(current)
                assert blocks == _blocks(reference)[0] and events[-2]["delta"]["stop_reason"] == "end_turn"
                for bad in (
                    [_PROMPT, {"role": "assistant", "content": [_TOOL_USE]}, {"role": "user", "content": [
                        {**_TOOL_RESULT, "tool_use_id": "toolu_different"}]}],
                    [_PROMPT, {"role": "assistant", "content": [_TOOL_USE]}, {"role": "user", "content": [_TOOL_RESULT, _TOOL_RESULT]}],
                    [_PROMPT, {"role": "assistant", "content": [_TOOL_USE]}, {"role": "user", "content": [
                        {"type": "text", "text": "Result must come first."}, _TOOL_RESULT]}],
                ):
                    invalid = await native.post(_PROFILE, headers=headers, json={**body, "messages": bad})
                    assert invalid.status_code == 400 and invalid.json()["error"]["type"] == "invalid_request_error", invalid.text
                if force:
                    for invalid_fields in (
                        {"tool_choice": {**_FORCED, "name": "not_declared"}},
                        {"tools": [_DECLARATION, _DECLARATION]},
                    ):
                        invalid = await native.post(_PROFILE, headers=headers, json={**body, **invalid_fields})
                        assert invalid.status_code == 400 and invalid.json()["error"]["type"] == "invalid_request_error", invalid.text
                assert received == ["/v1/chat/completions", "/v1/messages"] * 2
            elif mode != "disconnect_after_arguments":
                current = await native.post(_PROFILE, headers=headers, json=body)
                receipt_ids.append(_identify(current))
                events = _events(current)
                assert any(event.get("delta", {}).get("type") == "input_json_delta" for event in events) == (
                    mode in {"incomplete_arguments", "parallel_output"}
                )
                assert "synthetic_other_tool" not in current.text
                assert _DECOY["name"] not in current.text and "toolu_serial_violation" not in current.text
                assert events[-1]["type"] == "error" and not any(event["type"] == "message_stop" for event in events)
            else:
                async with native.stream("POST", _PROFILE, headers=headers, json=body) as current:
                    assert current.status_code == 200
                    async for line in current.aiter_lines():
                        if line.startswith("data:") and "input_json_delta" in line:
                            break
                    else:
                        pytest.fail("The tool argument fragment must arrive before disconnecting.")
                await asyncio.wait_for(disconnected.wait(), 4)
                async with asyncio.timeout(5):
                    while not receipt_ids:
                        async with committed_database() as reader:
                            call = await reader.scalar(select(LLMCall).where(
                                LLMCall.llm_id == llm.id, LLMCall.status == "cancelled"))
                            if call is not None:
                                attempt = await reader.get(LLMInferenceAttempt, call.inference_attempt_id)
                                assert attempt is not None
                                receipt_ids.append((attempt.inference_id, call.id))
                        await asyncio.sleep(.025)
            assert len(received) == (4 if exchange else 1)
            for index, (inference_id, call_id) in enumerate(receipt_ids):
                overview = await native.get(f"/api/llm/openai/inferences/{inference_id}", headers=headers)
                expected = "completed" if exchange else "stopped" if mode == "disconnect_after_arguments" else "failed"
                assert overview.status_code == 200 and overview.json()["status"] == expected, overview.text
                assert overview.json()["attempts"][0]["call_ids"] == [str(call_id)]
                async with committed_database() as reader:
                    call = await reader.get(LLMCall, call_id)
                    assert call is not None and call.provider_code == "anthropic-api" and call.requester_user_id == owner.id
                    assert await reader.get(LLMProviderPermit, call_id) is None
                    if exchange:
                        assert call.status == "completed" and call.finish_reason == ("tool_use" if index == 0 else "end_turn")
                        assert (call.input_tokens, call.output_tokens, call.cache_read_tokens, call.cache_write_tokens) == (12, 4, 3, 2)
                        assert call.cost == pytest.approx((7 * 2 + 2 * 2 + 3 + 4 * 4) / 1_000_000)
                        if index == 0:
                            [requested] = call.tool_calls
                            assert requested["id"] == _TOOL_ID and requested["name"] == _NAME
                            assert requested["type"] == "function" and requested["arguments"] == _ARGUMENTS
                            assert requested["status"] == "requested" and requested.get("started_at")
                            assert requested.get("completed_at") is None
                        else:
                            assert not call.tool_calls
                        assert json.loads(call.raw_response)["content"] == ([_TOOL_USE] if index == 0 else [{"type": "text", "text": _ANSWER}])
                    else:
                        assert call.status == ("cancelled" if mode == "disconnect_after_arguments" else "error")
                        assert not call.tool_calls and not call.raw_response
    finally:
        release.set()
        await runner.cleanup()
