"""Full SDK model profiles for the legacy request serializer and older binaries."""

from collections.abc import Iterable, Mapping
from typing import cast

from pydantic_ai.profiles import ModelProfile, merge_profile
from pydantic_ai.profiles.openai import OpenAIModelProfile

from .provider_wire_profile import EndpointModelProfile, EndpointProvider
from .wire_profile import WireModelProfile


def sdk_model_profile(provider: str, model: str) -> ModelProfile | None:
    match provider:
        case "openai-codex":
            from pydantic_ai.profiles.openai_codex import openai_codex_model_profile

            return openai_codex_model_profile(model.removesuffix(":fast") or model)
        case "deepseek":
            from pydantic_ai.providers.deepseek import DeepSeekProvider

            return DeepSeekProvider.model_profile(model)
        case "openrouter":
            from pydantic_ai.providers.openrouter import OpenRouterProvider

            return OpenRouterProvider.model_profile(model)
        case "groq":
            from pydantic_ai.providers.groq import GroqProvider

            return GroqProvider.model_profile(model)
        case "xai":
            from pydantic_ai.profiles.grok import grok_model_profile

            return merge_profile(
                grok_model_profile(model),
                OpenAIModelProfile(openai_supports_encrypted_reasoning_content=True),
            )
        case "fireworks":
            from pydantic_ai.providers.fireworks import FireworksProvider

            return FireworksProvider.model_profile(model)
        case "nvidia" | "huggingface" | "mammouth" | "perplexity":
            return ModelProfile(supports_inline_system_prompts=True)
        case _:
            from pydantic_ai.profiles.openai import openai_model_profile

            return openai_model_profile(model)


def project_wire_profile(profile: Mapping[str, object] | None) -> WireModelProfile:
    """Translate a legacy SDK capability table to the native wire contract."""
    values = profile or {}

    def string(key: str, default: str) -> str:
        value = values.get(key, default)
        return value if isinstance(value, str) else default

    tags = values.get("thinking_tags")
    parts = tuple(cast(Iterable[object], tags)) if isinstance(tags, (tuple, list)) else ()
    markers = ("<think>", "</think>")
    if len(parts) == 2 and isinstance(parts[0], str) and isinstance(parts[1], str):
        markers = (parts[0], parts[1])
    unsupported = values.get("openai_unsupported_model_settings", ())
    settings = cast(Iterable[object], unsupported) if isinstance(unsupported, (list, tuple, set, frozenset)) else ()
    mode = values.get("openai_chat_send_back_thinking_parts", "auto")
    return WireModelProfile(
        system_role=string("openai_system_prompt_role", "system") or "system",
        thinking_tags=markers,
        supports_reasoning=bool(values.get("openai_supports_reasoning")),
        reasoning_default=bool(values.get("thinking_enabled_by_default")),
        reasoning_can_be_disabled=bool(values.get("openai_supports_reasoning_effort_none")),
        supports_reasoning_context=bool(values.get("openai_responses_supports_reasoning_context")),
        supports_reasoning_mode=bool(values.get("openai_responses_supports_reasoning_mode")),
        supports_encrypted_reasoning=bool(values.get("openai_supports_encrypted_reasoning_content")),
        supports_forced_tool_choice=bool(values.get("supports_forced_tool_choice", True)),
        supports_strict_tool_definition=bool(values.get("openai_supports_strict_tool_definition", True)),
        unsupported_parameters=tuple(item for item in settings if isinstance(item, str)),
        chat_thinking_mode=mode if isinstance(mode, str) else "",
        chat_thinking_field=string("openai_chat_thinking_field", ""),
        chat_thinking_requires_field=bool(values.get("openai_chat_thinking_requires_field_on_tool_calls")),
    )


def sdk_endpoint_projection(provider: EndpointProvider, model: str) -> EndpointModelProfile:
    efforts: tuple[str, ...] = ()
    use_default = False
    rejects_sampling = False
    match provider:
        case "anthropic":
            from pydantic_ai.profiles.anthropic import anthropic_model_profile

            rejects_sampling = bool((anthropic_model_profile(model) or {}).get("anthropic_disallows_sampling_settings"))
        case "gemini":
            from pydantic_ai.profiles.google import google_model_profile

            profile = google_model_profile(model) or {}
            if profile.get("supports_thinking", False):
                efforts = ("low", "medium", "high") if profile.get("thinking_always_enabled", False) else (
                    "none", "low", "medium", "high",
                )
        case "groq":
            from pydantic_ai.profiles.groq import groq_model_profile

            profile = groq_model_profile(model)
            if profile.get("groq_supports_graded_reasoning_effort", False):
                efforts = ("low", "medium", "high")
            elif profile.get("supports_thinking", False):
                efforts = ("high",) if profile.get("thinking_always_enabled", False) else ("none", "high")
                use_default = True
        case "xai":
            from pydantic_ai.profiles.grok import grok_model_profile

            native = (grok_model_profile(model) or {}).get("grok_reasoning_efforts", frozenset[str]())
            efforts = tuple(effort for effort in ("none", "low", "medium", "high", "xhigh") if effort in native)
        case "cerebras":
            from pydantic_ai.providers.cerebras import CerebrasProvider

            profile = CerebrasProvider.model_profile(model) or {}
            efforts = ("low", "medium", "high") if profile.get("thinking_always_enabled", False) else (
                ("none",) if profile.get("supports_thinking", False) else ()
            )
        case "cohere":
            from pydantic_ai.profiles.cohere import cohere_model_profile

            if (cohere_model_profile(model) or {}).get("supports_thinking", False):
                efforts = ("none", "high")
        case "fireworks":
            pass
    wire = WireModelProfile()
    if provider in {"groq", "xai", "fireworks"}:
        wire = project_wire_profile(dict(sdk_model_profile(provider, model) or {}))
    return EndpointModelProfile(
        wire=wire, efforts=efforts, high_effort_uses_default=use_default, rejects_sampling=rejects_sampling,
    )
