"""Emit the synthetic provider exchanges shared by the offline Rust probe."""

import json

import pytest

from tests.test_provider_parameters import forbid_real_provider_http  # noqa: F401 - shared HTTP guard
from tests.test_provider_parameters import run_sdk_inference_scenario


@pytest.mark.asyncio
@pytest.mark.parametrize("scenario", ["corrected", "rate_limited", "refused", "truncated"])
@pytest.mark.parametrize(("provider", "model", "protocol"), [
    ("deepseek", "deepseek-v4-pro", "chat"),
    ("openai-codex", "gpt-6-astra", "responses"),
])
async def test_emit_rust_provider_reference(monkeypatch, provider, model, protocol, scenario, responses_sse):
    reference = await run_sdk_inference_scenario(
        monkeypatch, provider, model, protocol, "high", "tool", responses_sse, scenario=scenario,
    )
    print(f"\nGALARIS_RUST_REFERENCE={json.dumps(reference)}")
