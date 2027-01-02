use serde_json::{Value, json};
use url::Url;

#[derive(Default)]
pub struct Options<'a> {
    pub voice: &'a str,
    pub language: &'a str,
    pub model: &'a str,
    pub speed: Option<f64>,
    pub stability: Option<f64>,
    pub similarity_boost: Option<f64>,
    pub style: Option<f64>,
    pub use_speaker_boost: Option<bool>,
}

pub fn language(value: &str) -> String {
    value
        .trim()
        .split('-')
        .next()
        .unwrap_or_default()
        .to_lowercase()
}
impl Options<'_> {
    pub fn configure(
        &self,
        endpoint: &mut Url,
        configured_voice: &str,
        stream: bool,
    ) -> Option<(String, Value)> {
        let selected = if self.voice.trim().is_empty() {
            configured_voice
        } else {
            self.voice.trim()
        };
        let voice = selected.strip_prefix("voice:").unwrap_or(selected);
        if matches!(voice, "" | "." | "..") || voice.chars().any(char::is_control) {
            return None;
        }
        endpoint
            .path_segments_mut()
            .ok()?
            .pop_if_empty()
            .extend(["text-to-speech", voice]);
        let model = match self.model.trim() {
            "" if stream => "eleven_flash_v2_5",
            "" => "eleven_multilingual_v2",
            other => other,
        };
        let speed = self.speed.unwrap_or(1.0);
        if !speed.is_finite() {
            return None;
        }
        let mut settings = json!({"speed":speed});
        for (field, number) in [
            ("stability", self.stability),
            ("similarity_boost", self.similarity_boost),
            ("style", self.style),
        ] {
            if let Some(value) = number {
                if !value.is_finite() || (field != "style" && !(0.0..=1.0).contains(&value)) {
                    return None;
                }
                settings[field] = json!(value);
            }
        }
        if let Some(enabled) = self.use_speaker_boost {
            settings["use_speaker_boost"] = json!(enabled);
        }
        Some((model.to_owned(), settings))
    }

    pub fn synthesis(
        &self,
        endpoint: &mut Url,
        voice: &str,
        text: &str,
    ) -> Option<(String, Value)> {
        let (model, settings) = self.configure(endpoint, voice, false)?;
        endpoint
            .query_pairs_mut()
            .append_pair("output_format", "mp3_44100_128");
        let mut body = json!({"text":text,"model_id":model,"voice_settings":settings});
        if !self.language.trim().is_empty() {
            body["language_code"] = json!(self.language.trim());
        }
        Some((model, body))
    }
}

#[cfg(test)]
#[path = "tests/speech_options.rs"]
mod speech_options;
