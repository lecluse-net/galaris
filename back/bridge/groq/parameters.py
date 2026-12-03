"""Groq serving restrictions apply even when the model author accepts a control."""

from app.llm import CHAT_PARAMETERS, RESPONSES_PARAMETERS, RequestParameterPolicy
from app.llm.facade import endpoint_model_profile


def model_parameter_policy(model: str) -> RequestParameterPolicy:
    profile = endpoint_model_profile("groq", model)
    return RequestParameterPolicy(
        chat=CHAT_PARAMETERS - {"logprobs", "top_logprobs", "logit_bias", "presence_penalty", "frequency_penalty"},
        responses=RESPONSES_PARAMETERS - {"top_logprobs", "user"},
        efforts=profile.efforts,
        effort_aliases=(("high", "default"),) if profile.high_effort_uses_default else (),
    )
