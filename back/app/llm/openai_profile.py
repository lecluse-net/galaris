"""Read the packaged Rust catalogue, with a compatibility adapter for older images."""

from functools import lru_cache

from core.native_runtime import RuntimeFeature, run_core_rule, runtime_binary

from .wire_profile import WireModelProfile


@lru_cache(maxsize=256)
def _wire_profile(model: str, codex: bool, *, native: bool) -> WireModelProfile:
    if native:
        return WireModelProfile.model_validate_json(run_core_rule(
            "openai-wire-profile", {"model": model, "codex": codex},
            feature=RuntimeFeature.OPENAI_WIRE_PROFILE,
        ))
    from .legacy_provider_profile import project_wire_profile, sdk_model_profile

    profile = sdk_model_profile("openai-codex" if codex else "openai-api", model)
    return project_wire_profile(dict(profile or {}))


def openai_wire_profile(model: str, *, codex: bool = False) -> WireModelProfile:
    return _wire_profile(model, codex, native=runtime_binary(RuntimeFeature.OPENAI_WIRE_PROFILE) is not None)
