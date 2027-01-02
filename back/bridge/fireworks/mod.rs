mod wire;
pub use wire::*;
use crate::app::llm::provider_catalog::ProviderProfile;

pub mod native_image;

pub const PROVIDER_PROFILE: ProviderProfile = ProviderProfile {
    adapter: &crate::app::llm::provider_catalog::Management::DEFAULT,
    code: "fireworks",
    display_name: "Fireworks AI",
    provider_type: "openai_compatible",
    auth_type: "api_key",
    base_url: "https://api.fireworks.ai/inference/v1",
    token_url: Some("https://app.fireworks.ai/settings/users/api-keys"),
    documentation_url: "https://docs.fireworks.ai/api-reference/introduction",
    icon: "rocket_launch",
    color: "orange",
    models_dev_id: Some("fireworks-ai"),
    supports_transcription: false,
    aliases: &[],
    capabilities: &["chat", "vision", "image_generation", "embedding"],
    configuration_fields: &[],
    management_key_url: None,
};

pub mod llm;
