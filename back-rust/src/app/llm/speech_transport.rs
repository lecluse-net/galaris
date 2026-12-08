use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use url::Url;

use super::{audio_transport::AUDIO_DEADLINE, provider_catalog, provider_resources};
use crate::{app::agent::contracts::InferenceError, bridge};

const MAX_MP3: usize = 32_000_000;

enum SpeechWire {
    Compatible,
    ElevenLabs,
    GoogleCloud,
    Azure,
    HuggingFace,
}

pub(super) struct SpeechDriver {
    endpoint: Url,
    credential: String,
    model: String,
    voice: Option<String>,
    wire: SpeechWire,
}

pub(super) struct Speech {
    pub bytes: Vec<u8>,
    pub request_id: Option<String>,
    pub model: String,
}

impl SpeechDriver {
    pub fn new(
        base: &str,
        provider_type: &str,
        code: Option<&str>,
        model: &str,
        resource_type: &str,
        config: &Value,
        credential: String,
    ) -> Result<Self, InferenceError> {
        if credential.is_empty() {
            return Err(InferenceError::Unavailable(
                "The speech provider requires an API key.",
            ));
        }
        let code = code
            .and_then(provider_catalog::by_code)
            .or_else(|| provider_catalog::by_endpoint(base))
            .map(|profile| profile.code);
        let wire = match code {
            Some("elevenlabs") => SpeechWire::ElevenLabs,
            Some("google-cloud-tts") => SpeechWire::GoogleCloud,
            Some("azure-speech") => SpeechWire::Azure,
            Some("huggingface") => SpeechWire::HuggingFace,
            Some("gemini") => {
                return Err(InferenceError::Unavailable(
                    "This provider offers PCM speech rather than MP3 audio.",
                ));
            }
            _ if provider_type == "elevenlabs" => SpeechWire::ElevenLabs,
            _ if provider_type == "openai_compatible" => SpeechWire::Compatible,
            _ => {
                return Err(InferenceError::Unavailable(
                    "The provider has no MP3 speech adapter.",
                ));
            }
        };
        let voice = (resource_type == "voice")
            .then(|| {
                model
                    .trim()
                    .strip_prefix("voice:")
                    .unwrap_or(model.trim())
                    .to_owned()
            })
            .filter(|voice| !voice.is_empty() && !voice.chars().any(char::is_control));
        let configured_url;
        let base = if matches!(wire, SpeechWire::Azure) {
            let region = config["region"]
                .as_str()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            if region.is_empty()
                || region.len() > 40
                || !region.bytes().all(|c| c.is_ascii_alphanumeric())
            {
                return Err(InferenceError::Unavailable(
                    "A valid Azure Speech region is required.",
                ));
            }
            configured_url = format!("https://{region}.tts.speech.microsoft.com/cognitiveservices");
            &configured_url
        } else {
            base
        };
        let endpoint = provider_resources::safe_endpoint(base)
            .map_err(|_| InferenceError::Unavailable("Invalid speech endpoint."))?;
        if matches!(wire, SpeechWire::HuggingFace)
            && (endpoint.scheme() != "https"
                || endpoint.host_str() != Some("router.huggingface.co")
                || endpoint.port().is_some()
                || endpoint.path().trim_end_matches('/') != "/v1")
        {
            return Err(InferenceError::Unavailable(
                "Invalid Hugging Face speech endpoint.",
            ));
        }
        if matches!(
            wire,
            SpeechWire::ElevenLabs | SpeechWire::Azure | SpeechWire::GoogleCloud
        ) && voice.is_none()
        {
            return Err(InferenceError::Unavailable(
                "The selected provider requires a configured voice resource.",
            ));
        }
        if matches!(wire, SpeechWire::HuggingFace) && resource_type != "model" {
            return Err(InferenceError::Unavailable(
                "Hugging Face speech requires a model resource.",
            ));
        }
        Ok(Self {
            endpoint,
            credential,
            model: model.trim().to_owned(),
            voice,
            wire,
        })
    }

    pub async fn run(self, input: String) -> Result<Speech, InferenceError> {
        let client = provider_resources::client().map_err(|_| failed())?;
        let mut endpoint = self.endpoint;
        let mut model = self.model;
        let google = matches!(self.wire, SpeechWire::GoogleCloud);
        let request = match self.wire {
            SpeechWire::Compatible => {
                path(&mut endpoint, &["audio", "speech"])?;
                let voice = if let Some(voice) = self.voice {
                    model = "gpt-4o-mini-tts".into();
                    voice
                } else {
                    "alloy".into()
                };
                client.post(endpoint).bearer_auth(&self.credential).json(&json!({
                    "model":model,"voice":voice,"input":input,"response_format":"mp3","speed":1.0,
                }))
            }
            SpeechWire::ElevenLabs => {
                let voice = self.voice.ok_or_else(failed)?;
                path(&mut endpoint, &["text-to-speech", &voice])?;
                endpoint
                    .query_pairs_mut()
                    .append_pair("output_format", "mp3_44100_128");
                model = "eleven_multilingual_v2".into();
                client
                    .post(endpoint)
                    .header("xi-api-key", &self.credential)
                    .json(&json!({
                        "text":input,"model_id":model,"voice_settings":{"speed":1.0},
                    }))
            }
            SpeechWire::GoogleCloud => {
                let voice = self.voice.ok_or_else(failed)?;
                path(&mut endpoint, &["text:synthesize"])?;
                client
                    .post(endpoint)
                    .header("X-Goog-Api-Key", &self.credential)
                    .json(&json!({
                        "input":{"text":input},"voice":{"name":voice,"languageCode":locale(&voice)},
                        "audioConfig":{"audioEncoding":"MP3","speakingRate":1.0,"pitch":0.0},
                    }))
            }
            SpeechWire::Azure => {
                let voice = self.voice.ok_or_else(failed)?;
                path(&mut endpoint, &["v1"])?;
                let body = format!(
                    "<speak version=\"1.0\" xml:lang=\"{}\"><voice name=\"{}\"><prosody rate=\"+0%\" pitch=\"+0st\">{}</prosody></voice></speak>",
                    locale(&voice),
                    escape(&voice),
                    escape(&input),
                );
                client
                    .post(endpoint)
                    .header("Ocp-Apim-Subscription-Key", &self.credential)
                    .header("Content-Type", "application/ssml+xml")
                    .header(
                        "X-Microsoft-OutputFormat",
                        "audio-24khz-48kbitrate-mono-mp3",
                    )
                    .header("User-Agent", "Galaris")
                    .body(body)
            }
            SpeechWire::HuggingFace => {
                let route = bridge::huggingface::audio_route(
                    &client,
                    &self.credential,
                    &model,
                    "text-to-speech",
                )
                .await?;
                model = route.model;
                client
                    .post(route.endpoint)
                    .bearer_auth(&self.credential)
                    .json(&json!({
                        "model":model,"input":input,"response_format":"mp3","speed":1.0,
                    }))
            }
        };
        let mut response = request
            .header(
                "Accept",
                if google {
                    "application/json"
                } else {
                    "audio/mpeg"
                },
            )
            .timeout(AUDIO_DEADLINE)
            .send()
            .await
            .map_err(|_| failed())?;
        if !response.status().is_success() {
            return Err(failed());
        }
        let request_id = ["x-request-id", "request-id"].into_iter().find_map(|name| {
            response
                .headers()
                .get(name)?
                .to_str()
                .ok()
                .filter(|id| id.len() <= 300 && !id.is_empty())
                .map(str::to_owned)
        });
        let bytes = if google {
            let data = provider_resources::read_json(response)
                .await
                .map_err(|_| failed())?;
            STANDARD
                .decode(data["audioContent"].as_str().ok_or_else(failed)?)
                .map_err(|_| failed())?
        } else {
            if response
                .content_length()
                .is_some_and(|size| size > MAX_MP3 as u64)
            {
                return Err(failed());
            }
            let mut content = Vec::new();
            while let Some(chunk) = response.chunk().await.map_err(|_| failed())? {
                if chunk.len() > MAX_MP3 - content.len() {
                    return Err(failed());
                }
                content.extend_from_slice(&chunk);
            }
            content
        };
        if bytes.len() > MAX_MP3
            || !(bytes.starts_with(b"ID3")
                || matches!(bytes.as_slice(),[0xff,flags,..] if flags&0xe0==0xe0))
        {
            return Err(InferenceError::InvalidOutput(
                "The speech provider returned no MP3 audio.",
            ));
        }
        Ok(Speech {
            bytes,
            model,
            request_id,
        })
    }
}

fn path(url: &mut Url, segments: &[&str]) -> Result<(), InferenceError> {
    url.path_segments_mut()
        .map_err(|_| failed())?
        .pop_if_empty()
        .extend(segments.iter().copied());
    Ok(())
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

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn failed() -> InferenceError {
    InferenceError::Provider("The speech provider did not return usable audio.")
}
