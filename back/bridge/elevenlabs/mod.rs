use crate::app::llm::provider_catalog::ProviderProfile;
pub(crate) mod generation;
#[cfg(test)]
#[path = "tests/support/realtime.rs"]
pub(crate) mod realtime;
pub(crate) mod speech;
use crate::modules::Module;

pub(crate) const PROVIDER_PROFILE: ProviderProfile = ProviderProfile {
    adapter: &llm::PROVIDER_MANAGEMENT,
    code: "elevenlabs",
    display_name: "ElevenLabs",
    provider_type: "elevenlabs",
    auth_type: "api_key",
    base_url: "https://api.elevenlabs.io/v1",
    token_url: Some("https://elevenlabs.io/app/settings/api-keys"),
    documentation_url: "https://elevenlabs.io/docs/api-reference/introduction",
    icon: "record_voice_over",
    color: "deep-purple-7",
    models_dev_id: None,
    supports_transcription: true,
    aliases: &[],
    capabilities: &[
        "speech",
        "transcription",
        "music_generation",
        "sound_generation",
    ],
    configuration_fields: &[],
    management_key_url: None,
};

pub(crate) const MODULE: Module = Module::new("bridge.elevenlabs");

pub(crate) mod llm;

pub(crate) mod catalog;

pub(crate) mod llm_audio;
