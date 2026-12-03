"""Capabilities on Anthropic's OpenAI-compatible endpoint."""

from app.llm import CHAT_PARAMETERS, RESPONSES_PARAMETERS, RequestParameterPolicy
from app.llm.facade import endpoint_model_profile


def model_parameter_policy(model: str) -> RequestParameterPolicy:
    rejects_sampling = endpoint_model_profile("anthropic", model).rejects_sampling
    unsupported = {"temperature", "top_p"} if rejects_sampling else set[str]()
    return RequestParameterPolicy(
        chat=(CHAT_PARAMETERS | {"thinking"}) - {"seed", "user", "logit_bias", "logprobs", "top_logprobs", "presence_penalty", "frequency_penalty"} - unsupported,
        responses=RESPONSES_PARAMETERS - unsupported,
        # The OpenAI compatibility layer ignores reasoning_effort; routers translate
        # their native reasoning object independently.
        reasoning_default=rejects_sampling,
        chat_thinking_budget=True,
        drop_when_reasoning=frozenset({"temperature", "top_p"}),
        temperature_max=1.0, exclusive_sampling=True,
    )
