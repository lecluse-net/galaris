"""Rust, older-runtime compatibility and the pinned SDK share these wire cases."""

from importlib.util import find_spec

import pytest

from app.llm import provider_wire_profile as profiles
from app.llm.provider_facade import ProviderConnection, request_parameter_policy_for
from core.native_runtime import RuntimeFeature, runtime_binary


GRADED = ("low", "medium", "high")
OPTIONAL = ("none", *GRADED)
DEEPSEEK_EFFORTS = ("none", "low", "high", "max")


def _parameter_policy(provider, model):
    return request_parameter_policy_for(ProviderConnection(
        id=None, name="Synthetic provider metadata", catalog_code=provider, provider_type="openai_compatible",
        base_url="https://provider.invalid/v1", api_key=None,
    ), model)


def _disable_endpoint_rule(monkeypatch, absent):
    def older_runtime(feature):
        return None if feature == absent else runtime_binary(feature)

    monkeypatch.setattr(profiles, "runtime_binary", older_runtime)


@pytest.mark.parametrize(("model", "adjustable", "always", "enabled", "force_in_reasoning"), [
    ("deepseek-chat", False, False, False, True),
    ("deepseek-reasoner", False, True, True, True),
    ("r1", False, True, False, True),
    ("deepseek-r1-distill-qwen-32b", False, True, False, True),
    ("deepseek-v4-pro", True, False, True, False),
    ("deepseek-v4-flash-0731", True, False, True, False),
    ("deepseek-v4", False, False, False, True),
    ("DeepSeek-V4-Pro", False, False, False, True),
    ("opaque-deployment", False, False, False, True),
])
def test_deepseek_compatibility_preserves_the_full_chat_wire(
    monkeypatch, model, adjustable, always, enabled, force_in_reasoning,
):
    feature = RuntimeFeature.PROVIDER_WIRE_PROFILE
    assert runtime_binary(feature) is not None
    native = profiles.deepseek_wire_profile(model)
    parameters = _parameter_policy("deepseek", model)
    assert native.adjustable_thinking is adjustable
    assert native.default_thinking is (always or enabled)
    assert native.wire.reasoning_default is enabled
    assert native.forced_tools_when_reasoning is force_in_reasoning
    assert native.wire.supports_forced_tool_choice is (model != "deepseek-reasoner")
    assert native.wire.chat_thinking_mode == "field"
    assert native.wire.chat_thinking_field == "reasoning_content"
    assert native.wire.chat_thinking_requires_field
    assert parameters.efforts == (DEEPSEEK_EFFORTS if adjustable else ())

    if find_spec("pydantic_ai") is not None:
        from pydantic_ai.providers.deepseek import DeepSeekProvider

        from app.llm.legacy_provider_profile import project_wire_profile

        raw = dict(DeepSeekProvider.model_profile(model) or {})
        assert native.wire == project_wire_profile(raw)
        assert bool(raw.get("thinking_always_enabled")) is always
        assert bool(raw.get("supports_thinking")) is (adjustable or always)
        assert bool(raw.get("supports_forced_tool_choice_with_thinking", True)) is force_in_reasoning

    _disable_endpoint_rule(monkeypatch, feature)
    assert profiles.deepseek_wire_profile(model) == native
    assert _parameter_policy("deepseek", model) == parameters


def _sdk_efforts(provider, model):
    if provider == "gemini":
        from pydantic_ai.profiles.google import google_model_profile

        legacy = google_model_profile(model) or {}
        if legacy.get("supports_thinking"):
            return GRADED if legacy.get("thinking_always_enabled") else OPTIONAL
    elif provider == "cerebras":
        from pydantic_ai.providers.cerebras import CerebrasProvider

        legacy = CerebrasProvider.model_profile(model) or {}
        if legacy.get("thinking_always_enabled"):
            return GRADED
        if legacy.get("supports_thinking"):
            return ("none",)
    else:
        from pydantic_ai.profiles.cohere import cohere_model_profile

        legacy = cohere_model_profile(model) or {}
        if legacy.get("supports_thinking"):
            return ("none", "high")
    return ()


@pytest.mark.parametrize(("provider", "model", "efforts"), [
    ("gemini", "gemini-pro", ()),
    ("gemini", "models/gemini-1.5-pro", ()),
    ("gemini", "gemini-2.0-flash", ()),
    ("gemini", "gemini-2.5-flash-image-preview", ()),
    ("gemini", "models/gemini-2.5-flash-lite", OPTIONAL),
    ("gemini", "gemini-2.5-pro", GRADED),
    ("gemini", "gemini-3.1-flash-lite", OPTIONAL),
    ("gemini", "gemini-3.1-pro-preview", GRADED),
    ("gemini", "gemma-3-27b-it", ()),
    ("gemini", "opaque-deployment", OPTIONAL),
    ("cerebras", "gpt-oss-120b", GRADED),
    ("cerebras", "GPT-OSS-120B", GRADED),
    ("cerebras", "ZAI-glm-4.7", ("none",)),
    ("cerebras", "qwen-3-235b-a22b", ()),
    ("cerebras", "llama-4-scout", ()),
    ("cerebras", "owner/gpt-oss-120b", ()),
    ("cohere", "command-a-reasoning-08-2025", ("none", "high")),
    ("cohere", "command-r-plus", ()),
    ("cohere", "command-a-REASONING", ()),
])
def test_legacy_endpoint_keeps_its_effort_controls_without_sdk(monkeypatch, provider, model, efforts):
    feature = RuntimeFeature.PROVIDER_ENDPOINT_PROFILES
    assert runtime_binary(feature) is not None
    native = profiles.endpoint_model_profile(provider, model)
    parameters = _parameter_policy(provider, model)
    assert native.efforts == efforts == parameters.efforts

    if find_spec("pydantic_ai") is not None:
        assert _sdk_efforts(provider, model) == efforts

    _disable_endpoint_rule(monkeypatch, feature)
    assert profiles.endpoint_model_profile(provider, model) == native
    assert _parameter_policy(provider, model) == parameters
