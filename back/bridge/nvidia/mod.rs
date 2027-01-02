mod wire;
pub use wire::*;
use crate::app::llm::provider_catalog::ProviderProfile;

pub const PROVIDER_PROFILE: ProviderProfile = ProviderProfile {
    adapter: &crate::app::llm::provider_catalog::Management::DEFAULT,
    code: "nvidia",
    display_name: "NVIDIA NIM",
    provider_type: "openai_compatible",
    auth_type: "api_key",
    base_url: "https://integrate.api.nvidia.com/v1",
    token_url: Some("https://build.nvidia.com/"),
    documentation_url: "https://docs.api.nvidia.com/nim/reference/llm-apis",
    icon: "developer_board",
    color: "light-green-9",
    models_dev_id: Some("nvidia"),
    supports_transcription: false,
    aliases: &[],
    capabilities: &["chat"],
    configuration_fields: &[],
    management_key_url: None,
};

pub mod llm;
