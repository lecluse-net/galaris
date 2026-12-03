"""xAI controls use Grok's capabilities, not OpenAI reasoning restrictions."""

from app.llm import CHAT_PARAMETERS, RESPONSES_PARAMETERS, RequestParameterPolicy
from app.llm.facade import endpoint_model_profile


def model_parameter_policy(model: str) -> RequestParameterPolicy:
    efforts = endpoint_model_profile("xai", model).efforts
    return RequestParameterPolicy(
        chat=CHAT_PARAMETERS, responses=RESPONSES_PARAMETERS,
        efforts=efforts, reasoning_fields=frozenset({"effort", "summary"}),
        reasoning_default=bool(efforts) and "none" not in efforts,
        drop_when_reasoning=frozenset({"presence_penalty", "frequency_penalty", "stop"}),
    )
