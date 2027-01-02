pub(crate) mod codex;

use crate::app::llm::provider_catalog::ProviderProfile;
use crate::modules::Module;

pub(crate) const API_PROFILE: ProviderProfile = ProviderProfile {
    adapter: &llm::API_MANAGEMENT,
    code: "openai-api",
    display_name: "OpenAI API",
    provider_type: "openai_compatible",
    auth_type: "api_key",
    base_url: "https://api.openai.com/v1",
    token_url: Some("https://platform.openai.com/api-keys"),
    documentation_url: "https://developers.openai.com/api/docs/quickstart",
    icon: "auto_awesome",
    color: "teal",
    models_dev_id: Some("openai"),
    supports_transcription: true,
    aliases: &[],
    capabilities: &[
        "chat",
        "vision",
        "image_generation",
        "embedding",
        "transcription",
        "speech",
        "realtime_conversation",
    ],
    configuration_fields: &[],
    management_key_url: None,
};

pub(crate) const CHATGPT_PROFILE: ProviderProfile = ProviderProfile {
    adapter: &llm::CHATGPT_MANAGEMENT,
    code: "openai-chatgpt",
    display_name: "OpenAI — ChatGPT",
    provider_type: "openai_chatgpt",
    auth_type: "oauth_device",
    base_url: "https://chatgpt.com/backend-api/codex",
    token_url: None,
    documentation_url: "https://learn.chatgpt.com/docs/auth",
    icon: "code",
    color: "deep-purple",
    models_dev_id: Some("openai"),
    supports_transcription: false,
    aliases: &[],
    capabilities: &["chat"],
    configuration_fields: &[],
    management_key_url: None,
};

pub(crate) const MODULE: Module = Module::new("bridge.openai");

pub(crate) mod realtime;

pub(crate) use galaris_bridge_openai::native_image;

pub(crate) mod llm;
#[cfg(not(any(test, galaris_coverage)))]
use galaris_bridge_openai::text;
#[cfg(any(test, galaris_coverage))]
mod catalog;
#[cfg(any(test, galaris_coverage))]
mod text;

pub(crate) use galaris_bridge_openai::llm_audio;
