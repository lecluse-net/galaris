mod wire;
pub use wire::*;
use crate::app::llm::provider_catalog::ProviderProfile;

pub const PROVIDER_PROFILE: ProviderProfile = ProviderProfile {
    adapter: &crate::app::llm::provider_catalog::Management::DEFAULT,
    code: "groq",
    display_name: "Groq",
    provider_type: "openai_compatible",
    auth_type: "api_key",
    base_url: "https://api.groq.com/openai/v1",
    token_url: Some("https://console.groq.com/keys"),
    documentation_url: "https://console.groq.com/docs/quickstart",
    icon: "bolt",
    color: "red",
    models_dev_id: Some("groq"),
    supports_transcription: true,
    aliases: &[],
    capabilities: &["chat", "vision", "transcription"],
    configuration_fields: &[],
    management_key_url: None,
};

pub mod llm;
