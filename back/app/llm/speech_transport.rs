use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use url::Url;

use super::{
    audio_transport::primary_language,
    provider_catalog, provider_resources,
};
use crate::{app::harness::contracts::InferenceError, bridge};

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
            configured_url = bridge::azure_speech::endpoint(base, config).ok_or(
                InferenceError::Unavailable("A valid Azure Speech region is required."),
            )?;
            &configured_url
        } else if matches!(wire, SpeechWire::HuggingFace) {
            bridge::huggingface::PROVIDER_PROFILE.base_url
        } else {
            base
        };
        let endpoint = provider_resources::safe_endpoint(base)
            .map_err(|_| InferenceError::Unavailable("Invalid speech endpoint."))?;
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
        self.run_localized(input, String::new()).await
    }

    pub async fn run_localized(
        self,
        input: String,
        language: String,
    ) -> Result<Speech, InferenceError> {
        self.render(input, bridge::elevenlabs::speech::Options {
            language: &language,
            ..Default::default()
        }, 0.0).await
    }

    pub(super) async fn render(
        self,
        input: String,
        options: bridge::elevenlabs::speech::Options<'_>,
        pitch: f64,
    ) -> Result<Speech, InferenceError> {
        let language = options.language.trim();
        let speed = options.speed.unwrap_or(1.0);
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
                let voice = if options.voice.is_empty() { &voice } else { options.voice };
                if !options.model.is_empty() {
                    model = options.model.to_owned();
                }
                client.post(endpoint).bearer_auth(&self.credential).json(&json!({
                    "model":model,"voice":voice,"input":input,"response_format":"mp3","speed":speed,
                }))
            }
            SpeechWire::ElevenLabs => {
                let voice = self.voice.ok_or_else(failed)?;
                let (selected, body) = options
                .synthesis(&mut endpoint, &voice, &input)
                .ok_or_else(failed)?;
                model = selected;
                client
                    .post(endpoint)
                    .header("xi-api-key", &self.credential)
                    .json(&body)
            }
            SpeechWire::GoogleCloud => {
                let voice = self.voice.ok_or_else(failed)?;
                let voice = if options.voice.is_empty() { voice } else { options.voice.to_owned() };
                path(&mut endpoint, &["text:synthesize"])?;
                let language = if language.is_empty() {
                    locale(&voice)
                } else {
                    language
                };
                client
                    .post(endpoint)
                    .header("X-Goog-Api-Key", &self.credential)
                    .json(&json!({
                        "input":{"text":input},"voice":{"name":voice,"languageCode":language},
                        "audioConfig":{"audioEncoding":"MP3","speakingRate":speed,"pitch":pitch},
                    }))
            }
            SpeechWire::Azure => {
                let voice = self.voice.ok_or_else(failed)?;
                path(&mut endpoint, &["v1"])?;
                let body = bridge::azure_speech::ssml(
                    &voice,
                    &input,
                    bridge::azure_speech::SpeechOptions {
                        language,
                        voice: options.voice,
                        speed,
                        pitch,
                    },
                )
                .ok_or_else(failed)?;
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
                let mut body = json!({
                    "model":model,"input":input,"response_format":"mp3","speed":speed,
                });
                if !language.is_empty() {
                    body["language"] = json!(primary_language(language));
                }
                client
                    .post(route.endpoint)
                    .bearer_auth(&self.credential)
                    .json(&body)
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
                .filter(|id| id.chars().count() <= 300 && !id.is_empty())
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
            let mut content = Vec::new();
            while let Some(chunk) = response.chunk().await.map_err(|_| failed())? {
                content.try_reserve(chunk.len()).map_err(|_| failed())?;
                content.extend_from_slice(&chunk);
            }
            content
        };
        if !(bytes.starts_with(b"ID3")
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

fn failed() -> InferenceError {
    InferenceError::Provider("The speech provider did not return usable audio.")
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Json, Router, extract::OriginalUri, http::HeaderMap, routing::post};

    #[test]
    fn huggingface_speech_uses_only_the_pinned_audio_origin() {
        let driver = |kind| {
            SpeechDriver::new(
                "https://proxy.invalid:9443/custom/v1",
                "openai_compatible",
                Some("huggingface"),
                "org/fixture",
                kind,
                &json!({}),
                "synthetic-only".into(),
            )
        };
        assert!(driver("voice").is_err());
        let audio = driver("model").unwrap();
        assert!(matches!(audio.wire, SpeechWire::HuggingFace));
        assert_eq!(audio.endpoint.as_str(), "https://router.huggingface.co/v1");
    }

    #[tokio::test]
    async fn elevenlabs_speech_uses_the_configured_voice_and_returns_only_mp3() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/v1", listener.local_addr().unwrap());
        let router=Router::new().route("/v1/text-to-speech/test",post(|headers:HeaderMap,OriginalUri(uri):OriginalUri,Json(body):Json<Value>|async move{
            assert_eq!(headers["xi-api-key"],"synthetic-only");
            assert_eq!(headers["accept"],"audio/mpeg");
            assert_eq!(uri.query(),Some("output_format=mp3_44100_128"));
            assert_eq!(body["model_id"],"eleven_multilingual_v2");
            assert_eq!(body["voice_settings"],json!({"speed":1.0}));
            match body["text"].as_str() {
                Some("hello") => {
                    assert!(body.get("language_code").is_none());
                    "ID3fixture"
                }
                Some("bonjour") => {
                    assert_eq!(body["language_code"],"fr-CA");
                    "ID3bonjour"
                }
                _ => "",
            }
        }));
        let service = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let driver = || {
            SpeechDriver::new(
                &base,
                "elevenlabs",
                Some("elevenlabs"),
                "voice:test",
                "voice",
                &json!({}),
                "synthetic-only".into(),
            )
            .unwrap()
        };
        let result = driver().run("hello".into()).await.unwrap();
        assert_eq!(result.bytes, b"ID3fixture");
        let localized = driver()
            .run_localized("bonjour".into(), " fr-CA ".into())
            .await
            .unwrap();
        assert_eq!(localized.bytes, b"ID3bonjour");
        assert!(driver().run("empty".into()).await.is_err());
        let mut endpoint = Url::parse(&base).unwrap();
        let options = bridge::elevenlabs::speech::Options {
            voice: "voice:alternate",
            language: "fr-FR",
            speed: Some(1.1),
            stability: Some(0.7),
            similarity_boost: Some(0.8),
            style: Some(0.2),
            use_speaker_boost: Some(true),
            ..Default::default()
        };
        let (_, body) = options.synthesis(&mut endpoint, "test", "Hello").unwrap();
        assert_eq!(endpoint.path(), "/v1/text-to-speech/alternate");
        assert_eq!(
            body,
            json!({"text":"Hello","model_id":"eleven_multilingual_v2","language_code":"fr-FR","voice_settings":{"speed":1.1,"stability":0.7,"similarity_boost":0.8,"style":0.2,"use_speaker_boost":true}})
        );
        service.abort();
    }
}
