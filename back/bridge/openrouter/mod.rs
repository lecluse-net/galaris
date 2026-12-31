use crate::app::llm::provider_catalog::ProviderProfile;
use crate::modules::Module;

pub(crate) const PROVIDER_PROFILE: ProviderProfile = ProviderProfile {
    adapter: &llm::PROVIDER_MANAGEMENT,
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
        "music_generation",
    ],
    configuration_fields: &[],
    management_key_url: Some("https://openrouter.ai/settings/management-keys"),
};

pub(crate) mod generation;

pub(crate) const MODULE: Module = Module::new("bridge.openrouter");

pub(crate) mod native_image;

pub(crate) mod llm;

pub(crate) mod catalog;

pub(crate) mod llm_audio;

pub(crate) mod llm_defaults;
