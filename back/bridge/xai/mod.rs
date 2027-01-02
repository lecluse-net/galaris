mod wire;
pub use wire::*;
use crate::app::llm::provider_catalog::ProviderProfile;

pub const PROVIDER_PROFILE: ProviderProfile = ProviderProfile {
    adapter: &crate::app::llm::provider_catalog::Management::DEFAULT,
    code: "xai",
    display_name: "xAI",
    provider_type: "openai_compatible",
    auth_type: "api_key",
    base_url: "https://api.x.ai/v1",
    token_url: Some("https://console.x.ai/team/default/api-keys"),
    documentation_url: "https://docs.x.ai/docs/overview",
    icon: "close",
    color: "grey-9",
    models_dev_id: Some("xai"),
    supports_transcription: false,
    aliases: &[],
    capabilities: &["chat"],
    configuration_fields: &[],
    management_key_url: None,
};

pub mod llm;
