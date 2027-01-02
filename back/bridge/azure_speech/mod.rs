use crate::app::llm::provider_catalog::{ConfigurationField, ProviderProfile};

pub const PROVIDER_PROFILE: ProviderProfile = ProviderProfile {
    adapter: &llm::PROVIDER_MANAGEMENT,
    code: "azure-speech",
    display_name: "Azure AI Speech",
    provider_type: "azure_speech",
    auth_type: "optional_api_key",
    base_url: "https://{region}.tts.speech.microsoft.com/cognitiveservices",
    token_url: Some("https://portal.azure.com/"),
    documentation_url: "https://learn.microsoft.com/azure/ai-services/speech-service/rest-text-to-speech",
    icon: "spatial_audio_off",
    color: "light-blue-9",
    models_dev_id: None,
    supports_transcription: false,
    aliases: &[],
    capabilities: &["speech"],
    configuration_fields: &[ConfigurationField {
        key: "region",
        label: "Région Azure",
        required: false,
        placeholder: Some("Ex : francecentral, westeurope"),
    }],
    management_key_url: None,
};

mod synthesis;
pub use synthesis::*;

#[cfg(test)]
mod tests;

pub mod llm;

pub mod catalog;

pub mod llm_audio;
