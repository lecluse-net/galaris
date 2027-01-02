mod wire;
pub use wire::*;
use crate::app::llm::provider_catalog::ProviderProfile;

pub const PROVIDER_PROFILE: ProviderProfile = ProviderProfile {
    adapter: &llm::PROVIDER_MANAGEMENT,
    code: "perplexity",
    display_name: "Perplexity",
    provider_type: "openai_compatible",
    auth_type: "api_key",
    base_url: "https://api.perplexity.ai/v1",
    token_url: Some("https://www.perplexity.ai/settings/api"),
    documentation_url: "https://docs.perplexity.ai/getting-started/quickstart",
    icon: "manage_search",
    color: "cyan-8",
    models_dev_id: Some("perplexity"),
    supports_transcription: false,
    aliases: &["https://api.perplexity.ai"],
    capabilities: &["chat"],
    configuration_fields: &[],
    management_key_url: None,
};

pub mod llm;
