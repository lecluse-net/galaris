"""Exercise production native lanes against a real, local synthetic provider."""

import asyncio
from pathlib import Path
from uuid import uuid4

import pytest
from aiohttp import web
from fastapi.responses import StreamingResponse
from sqlalchemy import select

from app.llm import LLM, LLMProvider, rust_chat
from app.llm.contracts import ProtocolInferenceRequest, TextInferenceRequest
from app.llm.facade import run_text_inference, rust_task_turn_protocol, rust_text_chat_turn_protocol, rust_turn_protocol
from app.llm.models import LLMCall
from app.llm.protocol_inference import protocol_response, read_completed_protocol_stream
from app.llm.provider_errors import ProviderHTTPError
from app.llm.rust_chat import rust_protocol_transport_available
from core import settings
from core.native_runtime import RuntimeFeature, runtime_binary, runtime_supports
from core.util import get_encryption_service
from tests import conftest as inference_fixtures


chat_completions_sse = inference_fixtures.chat_completions_sse
responses_sse = inference_fixtures.responses_sse


async def configure_local_model(db, catalog_code, port):
    provider = await db.scalar(select(LLMProvider).where(LLMProvider.catalog_code == catalog_code))
    if provider is None:
        provider = LLMProvider(name=f"Synthetic {catalog_code}", catalog_code=catalog_code)
    provider.provider_type = "openai_compatible"
    provider.base_url = f"http://127.0.0.1:{port}/v1"
    provider.is_active = True
    provider.api_key = get_encryption_service().encrypt("synthetic-key")
    model = LLM(provider=provider, code=f"synthetic-{uuid4().hex}", llm_name="opaque-deployment",
                label="Synthetic deployment", cost_per_input_token=1, cost_per_output_token=2)
    db.add(model)
    await db.commit()
    return model


def test_legacy_runtime_only_admits_existing_development_lanes(monkeypatch):
    old_binary = Path("/opt/galaris/runtime-v85/galaris-runtime")
    assert runtime_supports(old_binary, RuntimeFeature.INFERENCE_TRANSCRIPT)
    assert not runtime_supports(old_binary, RuntimeFeature.LIVE_CHAT_PROVIDER_TRANSPORT)
    monkeypatch.setattr(rust_chat, "runtime_binary", lambda feature: (
        old_binary if runtime_supports(old_binary, feature) else None
    ))
    deepseek, anthropic = [LLM(provider=LLMProvider(
        catalog_code=code, provider_type="openai_compatible", base_url="http://127.0.0.1:8080/v1",
    )) for code in ("deepseek", "anthropic-api")]

    monkeypatch.setattr(settings, "APP_ENV", "dev")
    assert rust_turn_protocol(deepseek, old_binary) == "chat"
    assert rust_turn_protocol(anthropic, old_binary) is None
    monkeypatch.setattr(settings, "APP_ENV", "prod")
    assert rust_turn_protocol(deepseek, old_binary) is None


@pytest.mark.parametrize(("catalog_code", "url"), [
    (None, "https://unspecified.example.test/v1"),
    ("anthropic-api", "http://remote.example.test/v1"),
    ("anthropic-api", "https://user:pass@remote.example.test/v1"),
])
def test_native_transport_does_not_admit_unknown_or_ineligible_endpoints(catalog_code, url):
    model = LLM(provider=LLMProvider(catalog_code=catalog_code, provider_type="openai_compatible", base_url=url))
    assert not rust_chat.supports_rust_protocol_transport(model)


@pytest.mark.parametrize(("url", "admitted"), [
    ("http://private.example.test/v1", True),
    ("https://user:pass@private.example.test/v1", False),
    ("https://private.example.test/v1?model=override", False),
])
def test_configured_gateway_does_not_become_a_native_http_provider(url, admitted):
    binary = runtime_binary(RuntimeFeature.LIVE_CHAT_PROVIDER_TRANSPORT)
    assert binary is not None
    model = LLM(provider=LLMProvider(provider_type="openai_compatible", base_url=url))
    assert rust_text_chat_turn_protocol(model, binary) == ("chat" if admitted else None)
    assert rust_turn_protocol(model, binary) is None
    assert not rust_chat.supports_rust_protocol_transport(model)


@pytest.mark.asyncio
@pytest.mark.parametrize(("catalog_code", "protocol"), [
    ("anthropic-api", "chat"),
    ("gemini", "chat"),
    ("cerebras", "chat"),
    ("cohere", "chat"),
    ("mistral", "chat"),
    ("together", "chat"),
    ("deepseek", "chat"),
    ("openrouter", "responses"),
    ("openai-api", "responses"),
    ("groq", "responses"),
    ("fireworks", "responses"),
    ("nvidia", "responses"),
    ("huggingface", "responses"),
    ("mammouth", "responses"),
])
async def test_production_turn_admission_and_durable_replay_use_native_provider_transport(
    inference_db, monkeypatch, unused_tcp_port, chat_completions_sse, responses_sse, catalog_code, protocol,
):
    monkeypatch.setattr(settings, "APP_ENV", "prod")
    binary = runtime_binary(RuntimeFeature.LIVE_CHAT_PROVIDER_TRANSPORT)
    assert binary is not None, "Qualify the current packaged runtime, not a compatibility binary."

    model = await configure_local_model(inference_db, catalog_code, unused_tcp_port)
    assert rust_protocol_transport_available(model)
    assert rust_task_turn_protocol(model, binary) == protocol
    if catalog_code in {"fireworks", "groq", "nvidia", "huggingface", "mammouth"}:
        assert rust_text_chat_turn_protocol(model, binary) == "responses"
        assert rust_turn_protocol(model, binary) is None

    prompt = "A synthetic provider prompt"
    answer = "A synthetic answer"
    calls = []

    async def generation(incoming):
        body = await incoming.json()
        calls.append(body)
        assert incoming.headers["Authorization"] == "Bearer synthetic-key"
        # Act on the selected HTTP representation, not merely the Rust journal decoder.
        assert incoming.headers["Accept"] == "text/event-stream"
        if protocol == "chat":
            wire = chat_completions_sse(model.llm_name, text=answer)
        else:
            wire = responses_sse({
                "id": "synthetic-response", "object": "response", "created_at": 1,
                "status": "completed", "model": model.llm_name,
                "output": [{"id": "answer", "type": "message", "role": "assistant", "status": "completed",
                            "content": [{"type": "output_text", "annotations": [], "text": answer}]}],
                "usage": {"input_tokens": 12, "output_tokens": 3, "total_tokens": 15},
            })
        return web.Response(text=wire, content_type="text/event-stream", headers={"X-Request-Id": "synthetic-request"})

    payload_key = "messages" if protocol == "chat" else "input"
    messages = [{"role": "user", "content": prompt}]
    request = ProtocolInferenceRequest(
        llm_id=model.id, prompt=prompt, purpose="lab.mechanism_run", protocol=protocol,
        body={"model": model.code, payload_key: messages, "stream": True},
        rust_transport=True, rust_chat_stream=protocol == "chat", preserve_message_history=True,
        allow_profile_fallback=False, profile_fallback_resolved=True, request_limit=1,
    )
    key = uuid4()
    server = web.Application()
    server.router.add_post("/v1/chat/completions" if protocol == "chat" else "/v1/responses", generation)
    runner = web.AppRunner(server)
    await runner.setup()
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        async with asyncio.timeout(30):
            response = await protocol_response(request, inference_id=key)
            assert isinstance(response, StreamingResponse)
            wire = [chunk async for chunk in response.body_iterator]
            result, replay = await read_completed_protocol_stream(key, request)
            assert [chunk async for chunk in replay] == wire
            [body] = calls
            assert body["model"] == model.llm_name and body[payload_key] == messages
            if catalog_code in {"gemini", "openai-api"}:
                text = await run_text_inference(TextInferenceRequest(
                    llm_id=model.id, prompt=prompt, purpose=request.purpose, request_limit=1,
                ))
                assert text.success and text.result == answer
                assert text.metadata["inference_backend"] == "rust_text"
                assert len(calls) == 2 and calls[-1][payload_key] == messages
    finally:
        await runner.cleanup()

    assert result.success and result.result == answer
    assert result.metadata["stream_decoder"] == "rust"
    assert result.usage.requests == 1


@pytest.mark.asyncio
@pytest.mark.parametrize("status", [404, 500])
async def test_perplexity_keeps_a_separately_accounted_native_text_protocol_fallback(
    inference_db, monkeypatch, unused_tcp_port, chat_completions_sse, status,
):
    monkeypatch.setattr(settings, "APP_ENV", "prod")
    model = await configure_local_model(inference_db, "perplexity", unused_tcp_port)
    paths = []

    async def generation(incoming):
        paths.append(incoming.path)
        assert incoming.headers["Accept"] == "text/event-stream"
        assert incoming.headers["Authorization"] == "Bearer synthetic-key"
        body = await incoming.json()
        assert body["model"] == model.llm_name
        if incoming.path.endswith("/responses"):
            assert "input" in body
            return web.json_response({"error": {"message": "Synthetic Responses rejection"}}, status=status)
        assert "messages" in body
        return web.Response(text=chat_completions_sse(model.llm_name, text="Synthetic fallback answer"),
                            content_type="text/event-stream")

    server = web.Application()
    server.router.add_post("/v1/responses", generation)
    server.router.add_post("/v1/chat/completions", generation)
    runner = web.AppRunner(server)
    await runner.setup()
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        async with asyncio.timeout(30):
            request = TextInferenceRequest(llm_id=model.id, prompt="Synthetic question",
                                           purpose="lab.mechanism_run", request_limit=2)
            if status == 404:
                answer = await run_text_inference(request)
                assert answer.success and answer.result == "Synthetic fallback answer"
                assert answer.metadata["inference_backend"] == "rust_text"
            else:
                with pytest.raises(ProviderHTTPError) as failure:
                    await run_text_inference(request)
                assert failure.value.status_code == status
    finally:
        await runner.cleanup()

    calls = (await inference_db.scalars(select(LLMCall).where(LLMCall.llm_id == model.id)
                                       .order_by(LLMCall.started_at))).all()
    assert paths == (["/v1/responses", "/v1/chat/completions"] if status == 404 else ["/v1/responses"])
    assert [call.status for call in calls] == (["error", "completed"] if status == 404 else ["error"])
