use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use url::Url;

use super::{provider_catalog, provider_resources};
use crate::{
    app::harness::contracts::{InferenceError, Usage, UsageQuality},
    bridge,
};

pub(super) fn primary_language(raw: &str) -> String {
    raw.trim()
        .split('-')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase()
}

#[derive(Clone, Copy)]
pub(super) enum AudioFormat {
    Webm,
    Mp4,
    Mp3,
    Ogg,
    Wav,
    Flac,
}

impl AudioFormat {
    pub fn from_mime(value: &str) -> Option<Self> {
        match value
            .split(';')
            .next()?
            .trim()
            .to_ascii_lowercase()
            .as_str()
        {
            "audio/webm" => Some(Self::Webm),
            "audio/mp4" => Some(Self::Mp4),
            "audio/mpeg" => Some(Self::Mp3),
            "audio/ogg" => Some(Self::Ogg),
            "audio/wav" | "audio/x-wav" => Some(Self::Wav),
            "audio/flac" => Some(Self::Flac),
            _ => None,
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::Webm => "webm",
            Self::Mp4 => "mp4",
            Self::Mp3 => "mp3",
            Self::Ogg => "ogg",
            Self::Wav => "wav",
            Self::Flac => "flac",
        }
    }

    pub fn mime(self) -> &'static str {
        match self {
            Self::Webm => "audio/webm",
            Self::Mp4 => "audio/mp4",
            Self::Mp3 => "audio/mpeg",
            Self::Ogg => "audio/ogg",
            Self::Wav => "audio/wav",
            Self::Flac => "audio/flac",
        }
    }
}

pub(super) struct Dictation {
    pub bytes: Vec<u8>,
    pub format: AudioFormat,
    pub language: String,
}

pub(super) struct Transcript {
    pub text: String,
    pub usage: Usage,
    pub request_id: Option<String>,
    pub effective_model: String,
}

enum Protocol {
    Compatible,
    OpenRouter,
    ElevenLabs,
    HuggingFace,
}

pub(super) struct TranscriptionDriver {
    endpoint: Url,
    model: String,
    credential: String,
    protocol: Protocol,
}

impl TranscriptionDriver {
    pub fn new(
        base: &str,
        provider_type: &str,
        code: Option<&str>,
        model: &str,
        credential: String,
    ) -> Result<Self, InferenceError> {
        let code = code
            .and_then(provider_catalog::by_code)
            .or_else(|| provider_catalog::by_endpoint(base))
            .map(|profile| profile.code);
        let protocol = match code {
            Some("openrouter") => Protocol::OpenRouter,
            Some("elevenlabs") => Protocol::ElevenLabs,
            Some("huggingface") => Protocol::HuggingFace,
            _ if provider_type == "elevenlabs" => Protocol::ElevenLabs,
            _ if provider_type == "openai_compatible" => Protocol::Compatible,
            _ => {
                return Err(InferenceError::Unavailable(
                    "The model provider has no batch transcription adapter.",
                ));
            }
        };
        // Hugging Face audio resolves a live model on its own pinned origins.
        // The configured chat URL neither receives this token nor gates audio.
        let endpoint =
            provider_resources::safe_endpoint(if matches!(protocol, Protocol::HuggingFace) {
                bridge::huggingface::PROVIDER_PROFILE.base_url
            } else {
                base
            })
            .map_err(|_| InferenceError::Unavailable("Invalid transcription endpoint."))?;
        Ok(Self {
            endpoint,
            model: model.to_owned(),
            credential,
            protocol,
        })
    }

    pub async fn run(self, input: Dictation) -> Result<Transcript, InferenceError> {
        let transcript = self.run_segment(input).await?;
        if transcript.text.is_empty() {
            return Err(InferenceError::InvalidOutput(
                "The transcription provider returned no usable transcript.",
            ));
        }
        Ok(transcript)
    }

    /// A valid recorder segment can consist entirely of silence. Missing or
    /// malformed provider output remains an error even for this use case.
    pub async fn run_segment(self, input: Dictation) -> Result<Transcript, InferenceError> {
        let client = provider_resources::client().map_err(|_| unavailable())?;
        let Dictation {
            bytes,
            format,
            language,
        } = input;
        let mut endpoint = self.endpoint;
        let mut model = self.model;
        let wire = match self.protocol {
            Protocol::HuggingFace => {
                let route = bridge::huggingface::audio_route(
                    &client,
                    &self.credential,
                    &model,
                    "automatic-speech-recognition",
                )
                .await?;
                endpoint = route.endpoint;
                model = route.model;
                if route.native {
                    Wire::Raw
                } else {
                    Wire::Multipart
                }
            }
            Protocol::OpenRouter => {
                extend(&mut endpoint, &["audio", "transcriptions"])?;
                Wire::Json
            }
            Protocol::ElevenLabs => {
                extend(&mut endpoint, &["speech-to-text"])?;
                model = model.strip_suffix("_realtime").unwrap_or(&model).to_owned();
                Wire::ElevenLabs
            }
            Protocol::Compatible => {
                extend(&mut endpoint, &["audio", "transcriptions"])?;
                Wire::Multipart
            }
        };
        let mut request = client.post(endpoint);
        if !self.credential.is_empty() {
            request = if matches!(wire, Wire::ElevenLabs) {
                request.header("xi-api-key", &self.credential)
            } else {
                request.bearer_auth(&self.credential)
            };
        }
        request = match wire {
            Wire::Multipart | Wire::ElevenLabs => {
                let eleven = matches!(wire, Wire::ElevenLabs);
                let file = reqwest::multipart::Part::bytes(bytes)
                    .file_name(format!("dictation.{}", format.extension()))
                    .mime_str(format.mime())
                    .map_err(|_| unavailable())?;
                let mut form = reqwest::multipart::Form::new()
                    .text(if eleven { "model_id" } else { "model" }, model.clone())
                    .part("file", file);
                let language = if eleven {
                    bridge::elevenlabs::speech::language(&language)
                } else {
                    language
                };
                if !language.is_empty() {
                    form = form.text(if eleven { "language_code" } else { "language" }, language);
                }
                request.multipart(form)
            }
            Wire::Json => {
                let mut body = json!({"model":model,"input_audio":{"data":STANDARD.encode(bytes),"format":format.extension()}});
                if !language.is_empty() {
                    body["language"] = json!(language);
                }
                request.json(&body)
            }
            Wire::Raw if language.is_empty() => {
                request.header("Content-Type", format.mime()).body(bytes)
            }
            Wire::Raw => request.json(&json!({"inputs":STANDARD.encode(bytes),
                "parameters":{"generation_parameters":{"language":language}}})),
        };
        let response = request.send().await.map_err(|_| unavailable())?;
        if !response.status().is_success() {
            return Err(InferenceError::Provider(
                "The transcription provider rejected the request.",
            ));
        }
        let receipt_headers = if matches!(wire, Wire::ElevenLabs) {
            ["request-id", "x-request-id"]
        } else {
            ["x-request-id", "request-id"]
        };
        let request_id = receipt_headers.into_iter().find_map(|key| {
            response
                .headers()
                .get(key)?
                .to_str()
                .ok()
                .filter(|id| id.chars().count() <= 300 && !id.is_empty())
                .map(str::to_owned)
        });
        let value = provider_resources::read_json(response)
            .await
            .map_err(|_| unavailable())?;
        let text = value["text"]
            .as_str()
            .map(str::trim)
            .ok_or(InferenceError::InvalidOutput(
                "The transcription provider returned no usable transcript.",
            ))?
            .to_owned();
        Ok(Transcript {
            text,
            usage: usage(&value["usage"]),
            request_id,
            effective_model: model,
        })
    }
}

enum Wire {
    Multipart,
    Json,
    ElevenLabs,
    Raw,
}

fn extend(url: &mut Url, segments: &[&str]) -> Result<(), InferenceError> {
    url.path_segments_mut()
        .map_err(|_| unavailable())?
        .pop_if_empty()
        .extend(segments.iter().copied());
    Ok(())
}

pub(super) fn usage(data: &Value) -> Usage {
    let count = |primary: &str, alternate: &str| {
        data[primary]
            .as_u64()
            .or_else(|| data[alternate].as_u64())
            .filter(|value| *value <= i32::MAX as u64)
    };
    let input = count("input_tokens", "prompt_tokens");
    let output = count("output_tokens", "completion_tokens");
    let (input, output) = if input
        .zip(output)
        .is_some_and(|(a, b)| a + b > i32::MAX as u64)
    {
        (None, None)
    } else {
        (input, output)
    };
    Usage {
        input_tokens: input.unwrap_or_default(),
        output_tokens: output.unwrap_or_default(),
        token_quality: match (input, output) {
            (Some(_), Some(_)) => UsageQuality::Exact,
            (None, None) => UsageQuality::Unknown,
            _ => UsageQuality::Partial,
        },
        ..Default::default()
    }
}

fn unavailable() -> InferenceError {
    InferenceError::Provider("The transcription provider did not return a usable response.")
}

#[cfg(test)]
mod tests {
    use axum::{Json, Router, extract::Multipart, http::HeaderMap, routing::post};
    use tokio::net::TcpListener;

    use super::*;

    #[tokio::test]
    async fn elevenlabs_transcribes_batch_audio_with_locale_and_native_receipt() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/v1", listener.local_addr().unwrap());
        let router = Router::new().route(
            "/v1/speech-to-text",
            post(|headers: HeaderMap, mut parts: Multipart| async move {
                assert_eq!(headers["xi-api-key"], "synthetic-only");
                assert!(headers.get("authorization").is_none());
                let mut fields = std::collections::BTreeMap::new();
                while let Some(part) = parts.next_field().await.unwrap() {
                    let name = part.name().unwrap().to_owned();
                    if name == "file" {
                        assert_eq!(part.content_type(), Some("audio/wav"));
                    }
                    assert!(fields.insert(name, part.bytes().await.unwrap()).is_none());
                }
                assert_eq!(fields.len(), 3);
                assert_eq!(fields["model_id"].as_ref(), b"scribe_v2");
                assert_eq!(fields["language_code"].as_ref(), b"fr");
                let text = match fields["file"].as_ref() {
                    b"speech" => Some(" hello "),
                    b"silent" => Some(" "),
                    _ => None,
                };
                (
                    [("request-id", "receipt"), ("x-request-id", "legacy")],
                    Json(json!({"text":text})),
                )
            }),
        );
        let service = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let driver = || {
            TranscriptionDriver::new(
                &base,
                "elevenlabs",
                Some("elevenlabs"),
                "scribe_v2_realtime",
                "synthetic-only".into(),
            )
            .unwrap()
        };
        let input = |data: &str| Dictation {
            bytes: data.as_bytes().to_vec(),
            format: AudioFormat::Wav,
            language: " FR-fr ".into(),
        };
        let result = driver().run(input("speech")).await.unwrap();
        assert_eq!(result.effective_model, "scribe_v2");
        assert_eq!(result.request_id.as_deref(), Some("receipt"));
        assert_eq!(result.text, "hello");
        assert!(driver().run(input("silent")).await.is_err());
        let silent = driver().run_segment(input("silent")).await.unwrap();
        assert!(silent.text.is_empty());
        assert_eq!(silent.request_id.as_deref(), Some("receipt"));
        assert!(driver().run_segment(input("malformed")).await.is_err());
        service.abort();
    }

    #[test]
    fn huggingface_transcription_ignores_the_saved_chat_origin() {
        let driver = TranscriptionDriver::new(
            "https://proxy.invalid:9443/custom/v1",
            "openai_compatible",
            Some("huggingface"),
            "org/fixture",
            "synthetic-only".into(),
        )
        .unwrap();
        assert!(matches!(driver.protocol, Protocol::HuggingFace));
        assert_eq!(driver.endpoint.as_str(), "https://router.huggingface.co/v1");
    }

    #[tokio::test]
    async fn groq_compatible_transcription_sends_multipart_and_reads_the_receipt() {
        const MODEL: &str = "whisper-large-v3-turbo";
        const AUDIO: &[u8] = b"synthetic audio";
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/openai/v1", listener.local_addr().unwrap());
        let app = Router::new().route(
            "/openai/v1/audio/transcriptions",
            post(|headers: HeaderMap, mut parts: Multipart| async move {
                assert_eq!(headers["authorization"], "Bearer synthetic-groq-key");
                let mut fields = std::collections::BTreeMap::new();
                while let Some(part) = parts.next_field().await.unwrap() {
                    let name = part.name().unwrap().to_owned();
                    if name == "file" {
                        assert_eq!(part.file_name(), Some("dictation.wav"));
                        assert_eq!(part.content_type(), Some("audio/wav"));
                    }
                    assert!(fields.insert(name, part.bytes().await.unwrap()).is_none());
                }
                assert_eq!(fields.len(), 3);
                assert_eq!(fields["model"].as_ref(), MODEL.as_bytes());
                assert_eq!(fields["language"].as_ref(), b"fr");
                assert_eq!(fields["file"].as_ref(), AUDIO);
                (
                    [("x-request-id", "synthetic-groq-transcription")],
                    Json(json!({"text": " Transcription synthétique. "})),
                )
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let result = TranscriptionDriver::new(
            &base,
            "openai_compatible",
            Some("groq"),
            MODEL,
            "synthetic-groq-key".into(),
        )
        .unwrap()
        .run(Dictation {
            bytes: AUDIO.to_vec(),
            format: AudioFormat::Wav,
            language: "fr".into(),
        })
        .await;
        server.abort();
        let result = result.unwrap();
        assert_eq!(result.effective_model, MODEL);
        assert_eq!(result.text, "Transcription synthétique.");
        assert_eq!(
            result.request_id.as_deref(),
            Some("synthetic-groq-transcription")
        );
        assert_eq!(result.usage.token_quality, UsageQuality::Unknown);
    }
}
