"""xAI provider bridge registration."""

from app.llm.facade import endpoint_model_profile
from app.llm.provider_catalog import ProviderProfile
from app.llm.provider_facade import (
    ProviderResponsesPolicy,
    register_provider,
    register_responses_policy,
    register_responses_transport,
)

from .responses import XAIResponsesTransport
from .parameters import model_parameter_policy
from app.llm.provider_facade import register_request_parameter_policy


PROFILE = ProviderProfile(
    code="xai",
    display_name="xAI",
    provider_type="openai_compatible",
    auth_type="api_key",
    base_url="https://api.x.ai/v1",
    token_url="https://console.x.ai/team/default/api-keys",
    documentation_url="https://docs.x.ai/docs/overview",
    icon="close",
    color="grey-9",
    models_dev_id="xai",
    supports_responses=True,
)

register_provider(PROFILE)
register_request_parameter_policy(PROFILE.code, model_parameter_policy)
register_responses_policy(
    PROFILE.code,
    ProviderResponsesPolicy(
        native_model_profile=lambda model: endpoint_model_profile("xai", model).wire,
        supports_compaction=True,
        store=False,
        send_reasoning_ids=True,
    ),
)
register_responses_transport(PROFILE.code, XAIResponsesTransport())

__all__ = ["PROFILE"]
