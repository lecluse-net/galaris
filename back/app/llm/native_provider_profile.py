"""Validate a signed provider declaration with the Rust runtime."""

from typing import Literal

from pydantic import BaseModel

from core.native_runtime import RuntimeFeature, run_core_rule

class NativeProviderProfile(BaseModel):
    base_url: str
    auth_type: Literal["api_key", "optional_api_key"]
    protocol: Literal["chat_completions"]


def validate_native_provider_profile(definition: bytes) -> NativeProviderProfile:
    return NativeProviderProfile.model_validate_json(run_core_rule(
        "provider-profile", {"definition": definition.decode("utf-8")},
        feature=RuntimeFeature.PLUGIN_PROVIDER_PROFILE,
    ))
