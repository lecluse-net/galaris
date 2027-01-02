mod wire;
pub use wire::*;
use crate::app::llm::provider_catalog::ProviderProfile;

pub const PROVIDER_PROFILE: ProviderProfile = ProviderProfile {
    adapter: &crate::app::llm::provider_catalog::Management::DEFAULT,
    code: "cerebras",
    display_name: "Cerebras",
    provider_type: "openai_compatible",
    auth_type: "api_key",
    base_url: "https://api.cerebras.ai/v1",
    token_url: Some("https://cloud.cerebras.ai/platform/"),
    documentation_url: "https://inference-docs.cerebras.ai/quickstart",
    icon: "memory",
    color: "cyan-9",
    models_dev_id: Some("cerebras"),
    supports_transcription: false,
    aliases: &[],
    capabilities: &["chat"],
    configuration_fields: &[],
    management_key_url: None,
};

#[cfg(test)]
mod tests;
pub mod llm;
