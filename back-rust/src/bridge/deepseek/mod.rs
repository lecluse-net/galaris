use crate::app::llm::provider_catalog::ProviderProfile;
use crate::modules::Module;

pub(crate) const PROVIDER_PROFILE: ProviderProfile = ProviderProfile {
    code: "deepseek",
    display_name: "DeepSeek",
    provider_type: "openai_compatible",
    auth_type: "api_key",
    base_url: "https://api.deepseek.com/v1",
    token_url: Some("https://platform.deepseek.com/api_keys"),
    documentation_url: "https://api-docs.deepseek.com/",
    icon: "travel_explore",
    color: "blue",
    models_dev_id: Some("deepseek"),
    supports_transcription: false,
    aliases: &[],
    capabilities: &["chat"],
    configuration_fields: &[],
    management_key_url: None,
};

pub(crate) const MODULE: Module = Module::new("bridge.deepseek");
