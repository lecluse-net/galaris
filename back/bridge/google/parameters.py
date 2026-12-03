"""Gemini OpenAI-compatibility controls (not the native generateContent schema)."""

from app.llm import CHAT_PARAMETERS, RESPONSES_PARAMETERS, RequestParameterPolicy
from app.llm.facade import endpoint_model_profile


def model_parameter_policy(model: str) -> RequestParameterPolicy:
    return RequestParameterPolicy(
        chat=CHAT_PARAMETERS - {"logit_bias", "logprobs", "top_logprobs", "user"},
        responses=RESPONSES_PARAMETERS,
        efforts=endpoint_model_profile("gemini", model).efforts,
    )
