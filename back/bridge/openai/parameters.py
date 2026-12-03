"""OpenAI endpoint controls projected from the native wire capabilities."""

from dataclasses import replace

from app.llm import (
    CHAT_PARAMETERS, RESPONSES_PARAMETERS, SAMPLING_PARAMETERS, RequestParameterPolicy,
)
from app.llm.facade import openai_wire_profile

from .codex_models import base_model_name


def model_parameter_policy(model: str) -> RequestParameterPolicy:
    profile = openai_wire_profile(model)
    # Keep explicit effort bounds at the provider, as before.
    efforts = ("low", "medium", "high", "xhigh", "max")
    if profile.reasoning_can_be_disabled:
        efforts = ("none", *efforts)
    chat = CHAT_PARAMETERS | frozenset({"metadata", "store", "service_tier", "prediction", "safety_identifier"})
    if profile.supports_reasoning:
        chat = chat - {"stop", "prediction"}
    responses = RESPONSES_PARAMETERS | frozenset({
        "service_tier", "prompt_cache_key", "prompt_cache_retention", "background", "safety_identifier",
    })
    fields = {"effort", "summary"}
    if profile.supports_reasoning_context:
        fields.add("context")
    if profile.supports_reasoning_mode:
        fields.add("mode")
    return RequestParameterPolicy(
        chat=chat, responses=responses, efforts=efforts if profile.supports_reasoning else (),
        reasoning_fields=frozenset(fields),
        reasoning_default=profile.reasoning_default,
        drop_when_reasoning=SAMPLING_PARAMETERS,
        chat_token_limit="max_completion_tokens", verbosity=True,
    )


def chatgpt_parameter_policy(model: str) -> RequestParameterPolicy:
    policy = model_parameter_policy(base_model_name(model))
    # Use the endpoint controls already exercised by the Chat-to-Responses transport.
    accepted = frozenset({"parallel_tool_calls", "store", "service_tier", "prompt_cache_key"})
    # ChatGPT's Chat transport converts tool calls to Responses before sending them.
    return replace(policy, responses=policy.responses & accepted, chat_supports_tools=True)
