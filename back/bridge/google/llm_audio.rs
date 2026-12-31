use crate::app::inference::contracts::InferenceError;
use crate::app::inference::speech_transport::{SpeechWire, Synthesis, failed, path};
pub(crate) struct Playback;
#[async_trait::async_trait]
impl SpeechWire for Playback {
    async fn decode(&self, response: reqwest::Response) -> Result<Vec<u8>, InferenceError> {
        let data = crate::app::llm::provider_resources::read_json(response)
            .await
            .map_err(|_| failed())?;
        STANDARD
            .decode(data["audioContent"].as_str().ok_or_else(failed)?)
            .map_err(|_| failed())
    }
    async fn encode(
        &self,
        request: Synthesis<'_>,
    ) -> Result<(reqwest::RequestBuilder, String), InferenceError> {
        let Synthesis {
            client,
            credential,
            input,
            options,
            mut endpoint,
            voice,
            model,
            pitch,
            ..
        } = request;
        let language = options.language.trim();
        let speed = options.speed.unwrap_or(1.0);
        let voice = voice.ok_or_else(failed)?;
        let voice = if options.voice.is_empty() {
            voice
        } else {
            options.voice.to_owned()
        };
        path(&mut endpoint, &["text:synthesize"])?;
        let language = if language.is_empty() {
            locale(&voice)
        } else {
            language
        };
        let request = client
            .post(endpoint)
            .header("X-Goog-Api-Key", &credential)
            .json(&json!({
                "input":{"text":input},"voice":{"name":voice,"languageCode":language},
                "audioConfig":{"audioEncoding":"MP3","speakingRate":speed,"pitch":pitch},
            }));
        Ok((request.header("Accept", "application/json"), model))
    }
}
fn locale(voice: &str) -> &str {
    let mut parts = voice.split('-');
    let (Some(language), Some(region)) = (parts.next(), parts.next()) else {
        return "en-US";
    };
    if (2..=3).contains(&language.len())
        && language.bytes().all(|c| c.is_ascii_lowercase())
        && region.len() == 2
        && region.bytes().all(|c| c.is_ascii_uppercase())
    {
        &voice[..language.len() + region.len() + 1]
    } else {
        "en-US"
    }
}

use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::json;
