use crate::app::llm::provider_catalog::ProviderProfile;
use crate::modules::Module;

pub(crate) const GEMINI_PROFILE: ProviderProfile = ProviderProfile {
    adapter: &crate::app::llm::provider_catalog::Management::DEFAULT,
    code: "gemini",
    display_name: "Google Gemini",
    provider_type: "openai_compatible",
    auth_type: "api_key",
    base_url: "https://generativelanguage.googleapis.com/v1beta/openai",
    token_url: Some("https://aistudio.google.com/app/apikey"),
    documentation_url: "https://ai.google.dev/gemini-api/docs/openai",
    icon: "diamond",
    color: "blue-7",
    models_dev_id: Some("google"),
    supports_transcription: false,
    aliases: &[],
    capabilities: &["chat", "vision", "image_generation", "embedding", "speech"],
    configuration_fields: &[],
    management_key_url: None,
};

pub(crate) const TTS_PROFILE: ProviderProfile = ProviderProfile {
    adapter: &llm::TTS_MANAGEMENT,
    code: "google-cloud-tts",
    display_name: "Google Cloud Text-to-Speech",
    provider_type: "google_cloud_tts",
    auth_type: "optional_api_key",
    base_url: "https://texttospeech.googleapis.com/v1",
    token_url: Some("https://console.cloud.google.com/apis/credentials"),
    documentation_url: "https://cloud.google.com/text-to-speech/docs/reference/rest",
    icon: "campaign",
    color: "blue-8",
    models_dev_id: None,
    supports_transcription: false,
    aliases: &[],
    capabilities: &["speech"],
    configuration_fields: &[],
    management_key_url: None,
};

pub(crate) const MODULE: Module = Module::new("bridge.google");

pub(crate) mod native_image;

pub(crate) mod llm;

pub(crate) mod catalog;

pub(crate) mod llm_audio;
