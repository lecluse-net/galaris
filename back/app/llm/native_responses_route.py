"""Provider-owned wire projection at the native Responses transport boundary."""

from typing import Any

from core.util import as_list

from .provider_facade import ProviderConnection, responses_policy_for


def add_native_reasoning_include(
    payload: dict[str, Any], connection: ProviderConnection, model: str,
) -> None:
    """Request portable reasoning when an admitted bridged turn disables storage."""
    policy = responses_policy_for(connection)
    if (policy is None or policy.native_model_profile is None
            or payload.get("store", policy.store) is not False
            or not policy.native_model_profile(model).supports_encrypted_reasoning):
        return
    field = "reasoning.encrypted_content"
    raw: object = payload.get("include", [])
    if isinstance(raw, list):
        values = as_list(raw)
        if field not in values:
            payload["include"] = [*values, field]
