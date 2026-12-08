use crate::app::llm::provider_catalog::ProviderProfile;
use crate::modules::Module;

pub(crate) const PROVIDER_PROFILE: ProviderProfile = ProviderProfile {
    code: "openrouter",
    display_name: "OpenRouter",
    provider_type: "openai_compatible",
    auth_type: "api_key",
    base_url: "https://openrouter.ai/api/v1",
    token_url: Some("https://openrouter.ai/settings/keys"),
    documentation_url: "https://openrouter.ai/docs/quickstart",
    icon: "hub",
    color: "indigo",
    models_dev_id: Some("openrouter"),
    supports_transcription: true,
    aliases: &[],
    capabilities: &[
        "decision",
        "chat",
        "vision",
        "image_generation",
        "embedding",
        "transcription",
        "speech",
        "audio_understanding",
        "video_understanding",
        "video_generation",
        "music_generation",
    ],
    configuration_fields: &[],
    management_key_url: Some("https://openrouter.ai/settings/management-keys"),
};

mod decisions;
pub(crate) mod generation;

pub(crate) use decisions::{
    DecisionError, DecisionEvidence, DecisionFailure, decide, decision_endpoint,
};

pub(crate) const MODULE: Module = Module::new("bridge.openrouter");

pub(crate) mod native_image;
