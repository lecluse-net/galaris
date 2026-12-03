"""DeepSeek provider bridge registration."""

from .parameters import model_parameter_policy
from app.llm.facade import deepseek_wire_profile
from app.llm.provider_facade import register_request_parameter_policy

from app.llm.provider_catalog import ProviderProfile
from app.llm.provider_facade import (
    ProviderResponsesPolicy,
    register_provider,
    register_provider_quota_reader,
    register_responses_policy,
)
from .quota import DeepSeekQuota


PROFILE = ProviderProfile(
    code="deepseek",
    display_name="DeepSeek",
    provider_type="openai_compatible",
    auth_type="api_key",
    base_url="https://api.deepseek.com/v1",
    token_url="https://platform.deepseek.com/api_keys",
    documentation_url="https://api-docs.deepseek.com/",
    icon="travel_explore",
    color="blue",
    models_dev_id="deepseek",
    supports_responses=True,
)

register_provider(PROFILE)
register_provider_quota_reader(PROFILE.code, DeepSeekQuota())
register_request_parameter_policy(PROFILE.code, model_parameter_policy)
register_responses_policy(
    PROFILE.code,
    ProviderResponsesPolicy(
        native_model_profile=lambda model: deepseek_wire_profile(model).wire,
        send_reasoning_ids=False,
    ),
)

__all__ = ["PROFILE"]
