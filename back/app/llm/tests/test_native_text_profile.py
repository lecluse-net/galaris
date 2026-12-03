"""Verify that native text requests use the provider's wire conventions."""

import pytest

from app.llm.facade import run_text_inference
from tests import conftest as inference_fixtures
from tests.test_text_inference import configure_provider, request_for

responses_sse = inference_fixtures.responses_sse


@pytest.mark.asyncio
@pytest.mark.parametrize(("catalog_code", "model", "message_key", "system_role"), [
    ("cerebras", "o1-mini-synthetic-alias", "messages", "system"),
    (None, "o1-mini-synthetic-alias", "messages", "user"),
    ("openai-api", "opaque-synthetic", "input", "system"),
])
async def test_native_text_does_not_infer_chat_only_provider_role_from_openai_model_name(
    inference_db, monkeypatch, responses_sse, catalog_code, model, message_key, system_role,
):
    llm, requests, _ = await configure_provider(inference_db, monkeypatch, responses_sse)
    llm.provider.catalog_code = catalog_code
    llm.llm_name = model
    await inference_db.commit()

    result = await run_text_inference(request_for(llm))

    assert result.metadata["inference_backend"] == "rust_text"
    assert result.result == "Bonjour !"
    [body] = requests
    assert body["model"] == model
    assert "input" not in body if message_key == "messages" else "messages" not in body
    assert [message["role"] for message in body[message_key]] == [system_role, "user"]
