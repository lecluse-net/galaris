use crate::app::llm::provider_catalog::ProviderProfile;
use crate::modules::Module;

pub(crate) const PROVIDER_PROFILE: ProviderProfile = ProviderProfile {
    adapter: &llm::PROVIDER_MANAGEMENT,
    code: "anthropic-api",
    display_name: "Anthropic API",
    provider_type: "openai_compatible",
    auth_type: "api_key",
    base_url: "https://api.anthropic.com/v1",
    token_url: Some("https://console.anthropic.com/settings/keys"),
    documentation_url: "https://platform.claude.com/docs/en/cli-sdks-libraries/libraries/openai-sdk",
    icon: "psychology",
    color: "deep-orange",
    models_dev_id: Some("anthropic"),
    supports_transcription: false,
    aliases: &[],
    capabilities: &["chat"],
    configuration_fields: &[],
    management_key_url: None,
};

pub(crate) const MODULE: Module = Module::new("bridge.anthropic");

pub(crate) mod llm;

pub(crate) mod catalog;

pub(crate) mod messages;
