use crate::app::llm::provider_catalog::ProviderProfile;
use crate::modules::Module;

pub(crate) const PROVIDER_PROFILE: ProviderProfile = ProviderProfile {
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

pub(crate) const MODULE: Module = Module::new("bridge.xai");
