use crate::app::llm::provider_catalog::{ConfigurationField, ProviderProfile};
use crate::modules::Module;

pub(crate) const PROVIDER_PROFILE: ProviderProfile = ProviderProfile {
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

pub(crate) const MODULE: Module = Module::new("bridge.azure_speech");
