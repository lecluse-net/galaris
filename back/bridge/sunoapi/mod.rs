use crate::app::llm::provider_catalog::ProviderProfile;
pub mod generation;

pub const PROVIDER_PROFILE: ProviderProfile = ProviderProfile {
    adapter: &llm::PROVIDER_MANAGEMENT,
    code: "sunoapi",
    display_name: "SunoAPI.org (third party)",
    provider_type: "sunoapi",
    auth_type: "api_key",
    base_url: "https://api.sunoapi.org/api/v1",
    token_url: Some("https://sunoapi.org/api-key"),
    documentation_url: "https://docs.sunoapi.org/",
    icon: "music_note",
    color: "orange",
    models_dev_id: None,
    supports_transcription: false,
    aliases: &[],
    capabilities: &["music_generation", "sound_generation"],
    configuration_fields: &[],
    management_key_url: None,
};

pub mod llm;

pub mod catalog;
mod protocol;
