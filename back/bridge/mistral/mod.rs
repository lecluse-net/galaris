mod wire;
pub use wire::*;
use crate::app::llm::provider_catalog::ProviderProfile;

pub const PROVIDER_PROFILE: ProviderProfile = ProviderProfile {
    adapter: &crate::app::llm::provider_catalog::Management::DEFAULT,
    code: "mistral",
    display_name: "Mistral AI",
    provider_type: "openai_compatible",
    auth_type: "api_key",
    base_url: "https://api.mistral.ai/v1",
    token_url: Some("https://console.mistral.ai/api-keys"),
    documentation_url: "https://docs.mistral.ai/getting-started/quickstart/",
    icon: "air",
    color: "amber-9",
    models_dev_id: Some("mistral"),
    supports_transcription: false,
    aliases: &[],
    capabilities: &["chat", "vision", "embedding"],
    configuration_fields: &[],
    management_key_url: None,
};

pub mod llm;
