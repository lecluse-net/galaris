"""Admit Responses routes whose provider accepts portable, id-less replay."""

from typing import Literal

from pydantic import BaseModel, ConfigDict

from .provider_catalog import resolve_provider_profile
from .provider_facade import ProviderResponsesPolicy, ReasoningEffort, chat_transport_for, responses_transport_for
from .provider_models import LLM
from .resource_discovery import provider_connection, responses_policy_for_model
from .wire_profile import WireModelProfile


# These profiles have a direct endpoint and require no Responses-to-Chat retry.
# OpenRouter's original Task protocol is separate to keep its old checkpoints.
_DIRECT_PORTABLE_PROVIDERS = frozenset({"groq", "fireworks", "nvidia", "huggingface", "mammouth"})


class PortableResponsesProfile(BaseModel):
    model_config = ConfigDict(frozen=True, extra="forbid")

    store: bool | None
    encrypted_reasoning: bool
    reasoning_fields: dict[Literal["context", "summary"], str]
    thinking_tags: tuple[str, str]


def portable_responses_policy(llm: LLM) -> ProviderResponsesPolicy | None:
    provider = llm.provider
    if llm.is_subscription or provider.provider_type != "openai_compatible":
        return None
    catalog = resolve_provider_profile(catalog_code=provider.catalog_code, base_url=provider.base_url)
    if (catalog is None or catalog.code not in _DIRECT_PORTABLE_PROVIDERS
            or catalog.provider_type != provider.provider_type or "chat" not in catalog.capabilities
            or responses_transport_for(provider_connection(provider, None)) is not None):
        return None
    policy = responses_policy_for_model(llm)
    if policy is None or policy.chat_fallback_statuses or policy.send_reasoning_ids is not False:
        return None
    return policy


def portable_responses_profile(llm: LLM, effort: ReasoningEffort | None) -> PortableResponsesProfile | None:
    policy = portable_responses_policy(llm) or responses_chat_fallback_policy(llm)
    if policy is None:
        return None
    profile = policy.native_model_profile(llm.llm_name) if policy.native_model_profile else WireModelProfile()
    fields: dict[Literal["context", "summary"], str] = {}
    if profile.supports_reasoning and effort != "none":
        if profile.supports_reasoning_context:
            fields["context"] = policy.reasoning_context or "all_turns"
        elif policy.reasoning_context in {"auto", "current_turn"}:
            fields["context"] = policy.reasoning_context
        if policy.reasoning_summary is not None:
            fields["summary"] = policy.reasoning_summary
    return PortableResponsesProfile(store=policy.store, encrypted_reasoning=profile.supports_encrypted_reasoning,
                                    reasoning_fields=fields, thinking_tags=profile.thinking_tags)


def responses_chat_fallback_policy(llm: LLM) -> ProviderResponsesPolicy | None:
    """The qualified direct provider with explicit Responses HTTP fallback."""
    provider = llm.provider
    if llm.is_subscription or provider.provider_type != "openai_compatible":
        return None
    catalog = resolve_provider_profile(catalog_code=provider.catalog_code, base_url=provider.base_url)
    if catalog is None or catalog.code != "perplexity":
        return None
    connection = provider_connection(provider, None)
    policy = responses_policy_for_model(llm)
    if (policy is None or not policy.chat_fallback_statuses or policy.send_reasoning_ids is not False
            or chat_transport_for(connection) is not None or responses_transport_for(connection) is not None):
        return None
    return policy
