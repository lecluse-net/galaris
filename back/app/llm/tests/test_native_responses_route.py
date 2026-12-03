"""Verify bridge route selection before a native client receives credentials."""

from pathlib import Path

import httpx
import pytest

from app.llm.provider_models import LLM, LLMProvider
from app.llm.rust_chat import (
    _RustChatTransport, rust_protocol_transport_available, rust_turn_protocol,
)
from core.native_runtime import RuntimeFeature, runtime_binary


@pytest.mark.parametrize(
    "catalog,provider_type,base_url,subscription,eligible",
    [
        ("xai", "openai_compatible", "https://api.x.ai/v1", False, True),
        ("xai", "openai_compatible", "http://127.0.0.1:8181/v1", False, True),
        ("xai", "openai_compatible", "http://invalid.example.test/v1", False, False),
        ("xai", "openai_compatible", "https://api.x.ai/v1?arg=1", False, False),
        ("xai", "custom", "https://api.x.ai/v1", False, False),
        (None, "openai_compatible", "https://api.x.ai/v1", False, False),
        ("openai-codex", "openai_codex", "https://chatgpt.com/backend-api/codex", True, True),
    ],
)
def test_native_responses_admission_is_bound_to_the_registered_adapter(
    catalog, provider_type, base_url, subscription, eligible,
):
    binary = runtime_binary(RuntimeFeature.BRIDGED_RESPONSES_TRANSPORT)
    if binary is None:
        pytest.skip("This qualification requires the current Rust runtime.")
    provider = LLMProvider(name="Synthetic provider", catalog_code=catalog,
                           provider_type=provider_type, base_url=base_url)
    llm = LLM(provider=provider, is_subscription=subscription)

    assert rust_protocol_transport_available(llm, protocol="responses") is eligible
    assert not rust_protocol_transport_available(llm, protocol="chat")
    assert rust_turn_protocol(llm, binary) == ("responses" if eligible else None)


@pytest.mark.asyncio
@pytest.mark.parametrize("method,url", [
    ("POST", "https://another.example.test/v1/responses"),
    ("POST", "https://provider.example.test:8443/v1/responses"),
    ("POST", "https://provider.example.test/v2/responses"),
    ("POST", "https://provider.example.test/v1/responses?from=elsewhere"),
    ("POST", "https://user@provider.example.test/v1/responses"),
    ("GET", "https://provider.example.test/v1/responses"),
])
async def test_bridged_transport_rejects_an_endpoint_outside_the_admitted_base(method, url):
    # The binary must never be spawned when the bridge changes the endpoint.
    transport = _RustChatTransport(
        Path("/missing-galaris-runtime"), protocol=True,
        bridged_endpoint=httpx.URL("https://provider.example.test/v1"),
    )
    request = httpx.Request(method, url, json={}, headers={"authorization": "Bearer synthetic"})
    with pytest.raises(httpx.TransportError, match="changed its admitted endpoint"):
        await transport.handle_async_request(request)
