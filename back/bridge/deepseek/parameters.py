"""DeepSeek thinking controls for Chat Completions and Responses."""

from app.llm import CHAT_PARAMETERS, RESPONSES_PARAMETERS, RequestParameterPolicy
from app.llm.facade import deepseek_wire_profile


def model_parameter_policy(model: str) -> RequestParameterPolicy:
    profile = deepseek_wire_profile(model)
    return RequestParameterPolicy(
        chat=CHAT_PARAMETERS - {"parallel_tool_calls", "user", "seed", "logit_bias"},
        responses=RESPONSES_PARAMETERS - {"store", "metadata", "user", "truncation", "top_logprobs"},
        efforts=("none", "low", "high", "max") if profile.adjustable_thinking else (),
        reasoning_default=profile.default_thinking,
        drop_when_reasoning=frozenset({"temperature", "top_p", "presence_penalty", "frequency_penalty", "logprobs", "top_logprobs"}),
        thinking_toggle=profile.adjustable_thinking,
        forced_tools_when_reasoning=profile.forced_tools_when_reasoning,
    )
