use crate::app::llm::provider_catalog::ProviderProfile;
use crate::modules::Module;

pub(crate) mod native_image;

pub(crate) const PROVIDER_PROFILE: ProviderProfile = ProviderProfile {
    adapter: &llm::PROVIDER_MANAGEMENT,
    code: "mammouth",
    display_name: "Mammouth AI",
    provider_type: "openai_compatible",
    auth_type: "api_key",
    base_url: "https://api.mammouth.ai/v1",
    token_url: Some("https://mammouth.ai/app/account/settings/api"),
    documentation_url: "https://info.mammouth.ai/docs/api-quick-start/",
    icon: "hub",
    color: "purple",
    models_dev_id: None,
    supports_transcription: false,
    aliases: &["https://api.mammouth.ai"],
    capabilities: &[
        "chat",
        "vision",
        "embedding",
        "image_generation",
        "audio_understanding",
        "video_understanding",
    ],
    configuration_fields: &[],
    management_key_url: None,
};

pub(crate) const MODULE: Module = Module::new("bridge.mammouth");

pub(crate) mod llm;

pub(crate) mod catalog;
