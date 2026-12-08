//! Provider definitions are owned by their bridges. Rows are configured connections.

use serde::Serialize;

use crate::bridge;

#[derive(Serialize)]
pub(crate) struct ConfigurationField {
    pub key: &'static str,
    pub label: &'static str,
    pub required: bool,
    pub placeholder: Option<&'static str>,
}

pub(crate) struct ProviderProfile {
    pub code: &'static str,
    pub display_name: &'static str,
    pub provider_type: &'static str,
    pub auth_type: &'static str,
    pub base_url: &'static str,
    pub token_url: Option<&'static str>,
    pub documentation_url: &'static str,
    pub icon: &'static str,
    pub color: &'static str,
    pub models_dev_id: Option<&'static str>,
    pub supports_transcription: bool,
    pub aliases: &'static [&'static str],
    pub capabilities: &'static [&'static str],
    pub configuration_fields: &'static [ConfigurationField],
    pub management_key_url: Option<&'static str>,
}

pub(super) const PROFILES: &[&ProviderProfile] = &[
    &bridge::openrouter::PROVIDER_PROFILE,
    &bridge::mammouth::PROVIDER_PROFILE,
    &bridge::openai::API_PROFILE,
    &bridge::openai::CODEX_PROFILE,
    &bridge::anthropic::PROVIDER_PROFILE,
    &bridge::deepseek::PROVIDER_PROFILE,
    &bridge::fireworks::PROVIDER_PROFILE,
    &bridge::groq::PROVIDER_PROFILE,
    &bridge::mistral::PROVIDER_PROFILE,
    &bridge::together::PROVIDER_PROFILE,
    &bridge::cerebras::PROVIDER_PROFILE,
    &bridge::google::GEMINI_PROFILE,
    &bridge::google::TTS_PROFILE,
    &bridge::xai::PROVIDER_PROFILE,
    &bridge::nvidia::PROVIDER_PROFILE,
    &bridge::huggingface::PROVIDER_PROFILE,
    &bridge::cohere::PROVIDER_PROFILE,
    &bridge::perplexity::PROVIDER_PROFILE,
    &bridge::elevenlabs::PROVIDER_PROFILE,
    &bridge::sunoapi::PROVIDER_PROFILE,
    &bridge::byteplus::PROVIDER_PROFILE,
    &bridge::azure_speech::PROVIDER_PROFILE,
];

pub(super) fn by_code(code: &str) -> Option<&'static ProviderProfile> {
    PROFILES
        .iter()
        .copied()
        .find(|profile| profile.code == code)
}

pub(super) fn by_endpoint(endpoint: &str) -> Option<&'static ProviderProfile> {
    let endpoint = endpoint.trim().trim_end_matches('/');
    PROFILES.iter().copied().find(|profile| {
        std::iter::once(profile.base_url)
            .chain(profile.aliases.iter().copied())
            .any(|candidate| {
                candidate
                    .trim_end_matches('/')
                    .eq_ignore_ascii_case(endpoint)
            })
    })
}
