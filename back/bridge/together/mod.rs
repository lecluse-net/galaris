mod wire;
pub use wire::*;
use crate::app::llm::provider_catalog::ProviderProfile;

pub const PROVIDER_PROFILE: ProviderProfile = ProviderProfile {
    adapter: &crate::app::llm::provider_catalog::Management::DEFAULT,
    code: "together",
    display_name: "Together AI",
    provider_type: "openai_compatible",
    auth_type: "api_key",
    base_url: "https://api.together.xyz/v1",
    token_url: Some("https://api.together.ai/settings/api-keys"),
    documentation_url: "https://docs.together.ai/docs/quickstart",
    icon: "groups",
    color: "purple",
    models_dev_id: Some("togetherai"),
    supports_transcription: false,
    aliases: &[],
    capabilities: &["chat"],
    configuration_fields: &[],
    management_key_url: None,
};

pub mod llm;
