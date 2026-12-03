"""Provider-specific Rust capabilities and compatibility for older images."""

from __future__ import annotations

from functools import lru_cache
from pathlib import Path
from typing import Literal

from pydantic import BaseModel, ConfigDict

from core.native_runtime import RuntimeFeature, run_core_rule, runtime_binary, runtime_supports
from core.util import as_dict
from .provider_facade import ReasoningEffort, request_parameter_policy_for
from .provider_models import LLM
from .request_parameters import adapt_request_parameters
from .resource_discovery import provider_connection
from .wire_profile import ChatLoopProfile, WireModelProfile

type EndpointProvider = Literal["anthropic", "gemini", "groq", "xai", "cerebras", "cohere", "fireworks"]


class DeepSeekModelProfile(BaseModel):
    model_config = ConfigDict(frozen=True, extra="forbid")

    wire: WireModelProfile
    adjustable_thinking: bool
    default_thinking: bool
    forced_tools_when_reasoning: bool


class EndpointModelProfile(BaseModel):
    model_config = ConfigDict(frozen=True, extra="forbid")

    wire: WireModelProfile
    efforts: tuple[str, ...]
    high_effort_uses_default: bool
    rejects_sampling: bool


@lru_cache(maxsize=256)
def _deepseek_profile(model: str, *, native: bool) -> DeepSeekModelProfile:
    if native:
        return DeepSeekModelProfile.model_validate_json(run_core_rule(
            "provider-wire-profile", {"provider": "deepseek", "model": model},
            feature=RuntimeFeature.PROVIDER_WIRE_PROFILE,
        ))
    from .legacy_provider_profile import project_wire_profile, sdk_model_profile

    legacy = dict(sdk_model_profile("deepseek", model) or {})
    always_thinks = bool(legacy.get("thinking_always_enabled"))
    return DeepSeekModelProfile(
        wire=project_wire_profile(legacy),
        adjustable_thinking=bool(legacy.get("supports_thinking")) and not always_thinks,
        default_thinking=bool(legacy.get("thinking_enabled_by_default")) or always_thinks,
        forced_tools_when_reasoning=bool(legacy.get("supports_forced_tool_choice_with_thinking", True)),
    )


def deepseek_wire_profile(model: str) -> DeepSeekModelProfile:
    return _deepseek_profile(model, native=runtime_binary(RuntimeFeature.PROVIDER_WIRE_PROFILE) is not None)


@lru_cache(maxsize=256)
def _openrouter_profile(model: str, *, native: bool) -> WireModelProfile:
    if native:
        return WireModelProfile.model_validate_json(run_core_rule(
            "provider-wire-profile", {"provider": "openrouter", "model": model},
            feature=RuntimeFeature.PROVIDER_WIRE_PROFILE,
        ))
    from .legacy_provider_profile import project_wire_profile, sdk_model_profile

    return project_wire_profile(dict(sdk_model_profile("openrouter", model) or {}))


def openrouter_wire_profile(model: str) -> WireModelProfile:
    return _openrouter_profile(model, native=runtime_binary(RuntimeFeature.PROVIDER_WIRE_PROFILE) is not None)


@lru_cache(maxsize=256)
def _endpoint_profile(provider: EndpointProvider, model: str, *, native: bool) -> EndpointModelProfile:
    if native:
        return EndpointModelProfile.model_validate_json(run_core_rule(
            "provider-wire-profile", {"provider": provider, "model": model},
            feature=RuntimeFeature.PROVIDER_ENDPOINT_PROFILES,
        ))
    from .legacy_provider_profile import sdk_endpoint_projection

    return sdk_endpoint_projection(provider, model)


def endpoint_model_profile(provider: EndpointProvider, model: str) -> EndpointModelProfile:
    return _endpoint_profile(
        provider, model, native=runtime_binary(RuntimeFeature.PROVIDER_ENDPOINT_PROFILES) is not None,
    )


def chat_loop_profile(
    llm: LLM, binary: Path, protocol: Literal["chat", "responses"], effort: ReasoningEffort | None,
) -> ChatLoopProfile | None:
    """Admit one Chat profile without changing earlier checkpoints' renderer."""
    if protocol != "chat" or not runtime_supports(binary, RuntimeFeature.PROFILED_CHAT_LOOP):
        return None
    from .rust_text import wire_model_profile

    profile = wire_model_profile(llm)
    role = profile.system_role
    if role not in ("system", "developer", "user"):
        raise ValueError("Unsupported Chat instruction role.")
    mode = profile.chat_thinking_mode
    field = profile.chat_thinking_field
    if mode == "field":
        if field not in ("reasoning", "reasoning_content"):
            raise ValueError("Unsupported Chat reasoning field.")
        rendered_mode = field
    elif mode in ("auto", "tags"):
        rendered_mode = mode
    else:
        rendered_mode = "omit"
    requires_reasoning = False
    if mode == "field" and profile.chat_thinking_requires_field:
        policy = request_parameter_policy_for(provider_connection(llm.provider, None), llm.llm_name)
        # Test the effective setting, not the requested one. A reasoning-only
        # deployment may not support turning off thinking.
        mapped = adapt_request_parameters({"reasoning_effort": effort}, policy, "chat")
        thinking = as_dict(mapped.get("thinking"))
        mapped_effort = mapped.get("reasoning_effort")
        if thinking.get("type") == "disabled":
            requires_reasoning = False
        elif isinstance(mapped_effort, str):
            requires_reasoning = mapped_effort != "none"
        else:
            requires_reasoning = policy.reasoning_default
    return ChatLoopProfile(
        system_role=role,
        thinking_tags=profile.thinking_tags,
        reasoning_mode=rendered_mode,
        requires_reasoning_field=requires_reasoning,
    )
