"""An explicit configured model chooses only the qualified direct Chat wire."""

import json

from aiohttp import web
from aiohttp.test_utils import TestServer
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
import pytest
from sqlalchemy import select, update

from app.llm.models import LLMCall
from app.llm.provider_models import LLM, LLMProvider
from app.plugin.tests.test_native_document_plugin import _standalone
from app.plugin.tests.test_plugins import _login
from core.settings import settings
from core.util.encryption import encrypt_value


CHAT = "/api/llm/openai/chat/completions"
CODE = "synthetic-direct-chat"
UPSTREAM_MODEL = "deepseek-v4-pro"
KEY = "synthetic-deepseek-direct-chat-key"


@pytest.mark.asyncio
async def test_native_explicit_direct_deepseek_chat_requires_the_qualified_effort_and_receipt(committed_database):
    publisher = Ed25519PrivateKey.generate().public_key().public_bytes_raw().hex()
    requests = []

    async def generation(request):
        body = await request.json()
        requests.append((request.path, request.headers.get("Authorization"), body))
        common = {"id": "synthetic-deepseek-direct", "model": UPSTREAM_MODEL, "object": "chat.completion.chunk"}
        first = {**common, "choices": [{"index": 0, "delta": {"content": "Synthetic DeepSeek reply"},
                                        "finish_reason": None}]}
        last = {**common, "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}], "usage": {
            "prompt_tokens": 12, "completion_tokens": 3, "total_tokens": 15,
            "prompt_cache_hit_tokens": 8, "prompt_cache_miss_tokens": 4,
        }}
        if body["messages"][-1]["content"] == "Synthetic invalid receipt":
            last["usage"]["prompt_cache_miss_tokens"] = 3  # The worker requires 8 + 4 == 12.
        return web.Response(text=f"data: {json.dumps(first)}\n\ndata: {json.dumps(last)}\n\ndata: [DONE]\n\n",
                            content_type="text/event-stream")

    upstream = web.Application()
    upstream.router.add_post("/v1/chat/completions", generation)
    upstream.router.add_post("/unqualified/v1/chat/completions", generation)
    async with TestServer(upstream) as server:
        endpoint = str(server.make_url("/v1"))
        async with committed_database.begin() as writer:
            provider = LLMProvider(name="Synthetic explicit DeepSeek", catalog_code="deepseek",
                                   provider_type="openai_compatible", base_url=endpoint, configuration={},
                                   api_key=encrypt_value(KEY), is_active=True)
            writer.add(provider)
            await writer.flush()
            model = LLM(llm_provider_id=provider.id, code=CODE, llm_name=UPSTREAM_MODEL,
                        label="Synthetic DeepSeek direct Chat", resource_type="model", primary_capability="chat",
                        service_capabilities=["chat"], input_text=True, output_text=True, is_subscription=False)
            writer.add(model)
            await writer.flush()
            provider_id, model_id = provider.id, model.id

        async with _standalone(settings.POSTGRES_DB, publisher, approved=False, environment={
            "PLUGIN_CATALOG_REMOTE_URL": "", "PLUGIN_CATALOG_REMOTE_PUBLIC_KEY": "",
        }) as native:
            caller = await _login(native, "LLM_API_ACCESS")
            unrelated = await _login(native, "LLM_PROVIDER_ACCESS")
            native.cookies.clear()
            messages = [{"role": "system", "content": "Synthetic instruction"},
                        {"role": "user", "content": "Synthetic prompt"}]
            text = {"model": CODE, "messages": messages, "stream": True}
            admitted = {**text, "reasoning_effort": "none"}

            assert (await native.post(CHAT, json=admitted)).status_code == 401
            assert (await native.post(CHAT, headers=unrelated, json=admitted)).status_code == 403
            missing = await native.post(CHAT, headers=caller, json={**admitted, "model": "synthetic-missing-model"})
            assert missing.status_code == 404
            for unsupported in (text, {**text, "reasoning_effort": "high"}, {**admitted, "stream": False},
                                {**admitted, "n": 2}, {**admitted, "galaris_llm_id": model_id}):
                assert (await native.post(CHAT, headers=caller, json=unsupported)).status_code == 501
            assert requests == []

            response = await native.post(CHAT, headers=caller, json=admitted)
            assert response.status_code == 200 and "Synthetic DeepSeek reply" in response.text, response.text
            assert response.text.count("data: [DONE]") == 1 and KEY not in response.text

            bad_messages = [messages[0], {"role": "user", "content": "Synthetic invalid receipt"}]
            incomplete = await native.post(CHAT, headers=caller, json={**admitted, "messages": bad_messages})
            assert incomplete.status_code == 200 and "stream_incomplete" in incomplete.text, incomplete.text
            assert "data: [DONE]" not in incomplete.text and KEY not in incomplete.text
            assert "prompt_cache_miss_tokens" not in incomplete.text

            async with committed_database.begin() as writer:
                await writer.execute(update(LLMProvider).where(LLMProvider.id == provider_id).values(
                    base_url=str(server.make_url("/unqualified/v1"))))
            refused = await native.post(CHAT, headers=caller, json=admitted)
            assert refused.status_code == 502 and KEY not in refused.text, refused.text

    expected_body = {
        "model": UPSTREAM_MODEL, "messages": messages, "stream": True,
        "thinking": {"type": "disabled"}, "stream_options": {"include_usage": True},
    }
    assert requests == [
        ("/v1/chat/completions", f"Bearer {KEY}", expected_body),
        ("/v1/chat/completions", f"Bearer {KEY}", {**expected_body, "messages": bad_messages}),
    ]
    async with committed_database.begin() as writer:
        receipts = (await writer.scalars(select(LLMCall).where(LLMCall.llm_id == model_id))).all()
        assert sorted(receipt.status for receipt in receipts) == ["completed", "error"]
        receipt = next(receipt for receipt in receipts if receipt.status == "completed")
        assert receipt.status == "completed" and receipt.finish_reason == "stop"
        assert (receipt.input_tokens, receipt.cache_read_tokens, receipt.output_tokens) == (12, 8, 3)
