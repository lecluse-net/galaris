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
mod tests {
    use super::*;
    #[test]
    fn azure_uses_the_selected_voice_locale_and_escaped_prosody() {
        let text = r#"A < B & "C" > 'D'"#;
        let xml = ssml(
            "fr-FR-AliceNeural",
            text,
            SpeechOptions {
                voice: "voice:de-DE-LenaNeural",
                language: "de-AT",
                speed: 1.125,
                pitch: -1.5,
            },
        )
        .unwrap();
        assert_eq!(
            xml,
            r#"<speak version="1.0" xml:lang="de-AT"><voice name="de-DE-LenaNeural"><prosody rate="+12%" pitch="-1.5st">A &lt; B &amp; &quot;C&quot; &gt; &#x27;D&#x27;</prosody></voice></speak>"#
        );
        let xml = ssml(
            "OtherVoice",
            text,
            SpeechOptions {
                speed: 0.25,
                pitch: 2.0,
                ..Default::default()
            },
        )
        .unwrap();
        assert!(xml.contains(r#"xml:lang="en-US""#) && xml.contains(r#"rate="-75%" pitch="+2st""#));
        assert!(ssml("", "empty voice", Default::default()).is_none());
        let region = format!("west-{}", "a".repeat(45));
        assert!(
            endpoint(
                PROVIDER_PROFILE.base_url,
                &serde_json::json!({"region":region})
            )
            .unwrap()
            .contains(&region)
        );
        assert!(
            ssml(
                "Voice",
                text,
                SpeechOptions {
                    speed: 4.1,
                    pitch: 21.0,
                    ..Default::default()
                }
            )
            .is_some()
        );
        for region in ["", "west.example", "evil/path", "other:user@host"] {
            assert!(
                endpoint(
                    PROVIDER_PROFILE.base_url,
                    &serde_json::json!({"region":region})
                )
                .is_none()
            );
        }
    }
}
