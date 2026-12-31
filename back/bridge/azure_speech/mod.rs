use crate::app::llm::provider_catalog::{ConfigurationField, ProviderProfile};
use crate::modules::Module;

pub(crate) const PROVIDER_PROFILE: ProviderProfile = ProviderProfile {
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

pub(crate) const MODULE: Module = Module::new("bridge.azure_speech");

pub(crate) const PUBLIC_VOICES: &str =
    "https://learn.microsoft.com/en-us/azure/ai-services/speech-service/language-support";

pub(crate) fn public_voices(page: &str) -> std::collections::BTreeSet<&str> {
    static VOICES: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
        r"[a-z]{2,3}-[A-Z]{2}-[A-Za-z]+(?::(?:DragonHDLatest|DragonHDOmniLatest)Neural|(?:Multilingual|TurboMultilingual)?Neural(?:HD)?)"
    ).expect("static Azure voice names")
    });
    VOICES.find_iter(page).map(|name| name.as_str()).collect()
}

pub(crate) fn endpoint(base: &str, configuration: &serde_json::Value) -> Option<String> {
    if !base.contains("{region}") {
        return Some(base.trim_end_matches('/').to_owned());
    }
    let region = configuration["region"]
        .as_str()?
        .trim()
        .to_ascii_lowercase();
    if region.is_empty()
        || !region
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-')
    {
        return None;
    }
    Some(base.trim_end_matches('/').replace("{region}", &region))
}

pub(crate) struct SpeechOptions<'a> {
    pub voice: &'a str,
    pub language: &'a str,
    pub speed: f64,
    pub pitch: f64,
}

impl Default for SpeechOptions<'_> {
    fn default() -> Self {
        Self {
            voice: "",
            language: "",
            speed: 1.0,
            pitch: 0.0,
        }
    }
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#x27;")
}

pub(crate) fn ssml(
    configured_voice: &str,
    input: &str,
    options: SpeechOptions<'_>,
) -> Option<String> {
    if !options.speed.is_finite() || !options.pitch.is_finite() {
        return None;
    }
    let override_voice = options
        .voice
        .trim()
        .strip_prefix("voice:")
        .unwrap_or(options.voice.trim());
    let voice = if override_voice.is_empty() {
        configured_voice
    } else {
        override_voice
    };
    if voice.is_empty() || voice.chars().any(char::is_control) {
        return None;
    }
    static LOCALE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"^[a-z]{2,3}-[A-Z]{2}").expect("static Azure locale")
    });
    let language = match options.language.trim() {
        "" => LOCALE.find(voice).map_or("en-US", |m| m.as_str()),
        language => language,
    };
    let rate = ((options.speed - 1.0) * 100.0).round_ties_even() as i32;
    Some(format!(
        "<speak version=\"1.0\" xml:lang=\"{}\"><voice name=\"{}\"><prosody rate=\"{rate:+}%\" pitch=\"{:+}st\">{}</prosody></voice></speak>",
        escape(language),
        escape(voice),
        options.pitch,
        escape(input)
    ))
}

#[cfg(test)]
mod tests;

pub(crate) mod llm;

pub(crate) mod catalog;

pub(crate) mod llm_audio;
