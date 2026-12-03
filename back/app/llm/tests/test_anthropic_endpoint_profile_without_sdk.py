"""Parities for the Anthropic endpoint metadata used before runtime v84."""

from importlib.util import find_spec

import pytest

from app.llm import provider_wire_profile
from bridge.anthropic.parameters import model_parameter_policy
from core.native_runtime import RuntimeFeature, runtime_binary


@pytest.mark.parametrize(("model", "rejects_sampling"), [
    ("claude-fable-5-1", True),
    ("claude-mythos-5-preview", True),
    ("claude-opus-4-7-20260410", True),
    ("claude-opus-4-8", True),
    ("claude-opus-5-5", True),
    ("claude-sonnet-5-latest", True),
    ("claude-haiku-5-5", True),
    ("claude-opus-4-6", False),
    ("claude-sonnet-4-6", False),
    ("claude-haiku-4-5", False),
    ("claude-mythos-preview", False),
    ("Claude-Opus-5", False),
    ("anthropic/claude-opus-5", False),
    ("custom-clone-of-claude-opus-5", False),
    ("future-anthropic-deployment", False),
])
def test_anthropic_compatibility_uses_the_same_sampling_policy_as_rust(monkeypatch, model, rejects_sampling):
    assert runtime_binary(RuntimeFeature.PROVIDER_ENDPOINT_PROFILES) is not None
    native = provider_wire_profile.endpoint_model_profile("anthropic", model)
    native_policy = model_parameter_policy(model)
    assert native.rejects_sampling is rejects_sampling

    if find_spec("pydantic_ai") is not None:
        # Optional historical oracle on the same fixtures. Never imported in
        # the environment specifically qualified without the SDK.
        from pydantic_ai.profiles.anthropic import anthropic_model_profile

        old = anthropic_model_profile(model) or {}
        assert bool(old.get("anthropic_disallows_sampling_settings")) is rejects_sampling

    # Only the endpoint metadata command is unavailable on older images.
    # Do not fake the provider policy or the preceding real Rust command.
    def older_runtime(feature):
        return None if feature == RuntimeFeature.PROVIDER_ENDPOINT_PROFILES else runtime_binary(feature)

    monkeypatch.setattr(provider_wire_profile, "runtime_binary", older_runtime)
    compatible = provider_wire_profile.endpoint_model_profile("anthropic", model)
    policy = model_parameter_policy(model)
    assert compatible == native
    assert policy == native_policy
    assert policy.reasoning_default is rejects_sampling
    for permitted in (policy.chat, policy.responses):
        assert ("temperature" in permitted) is not rejects_sampling
        assert ("top_p" in permitted) is not rejects_sampling
