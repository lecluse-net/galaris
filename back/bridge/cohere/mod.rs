mod wire;
pub use wire::*;
use crate::app::llm::provider_catalog::ProviderProfile;

pub const PROVIDER_PROFILE: ProviderProfile = ProviderProfile {
    adapter: &crate::app::llm::provider_catalog::Management::DEFAULT,
    code: "cohere",
    display_name: "Cohere",
    provider_type: "openai_compatible",
    auth_type: "api_key",
    base_url: "https://api.cohere.com/compatibility/v1",
    token_url: Some("https://dashboard.cohere.com/api-keys"),
    documentation_url: "https://docs.cohere.com/docs/compatibility-api",
    icon: "language",
    color: "green-7",
    models_dev_id: Some("cohere"),
    supports_transcription: false,
    aliases: &[],
    capabilities: &["chat", "embedding"],
    configuration_fields: &[],
    management_key_url: None,
};

pub mod llm;
