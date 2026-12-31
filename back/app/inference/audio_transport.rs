use super::adapters;
use crate::app::llm::provider_resources;
use crate::app::inference::contracts::{InferenceError, Usage, UsageQuality};
use serde_json::Value;
use url::Url;

pub(crate) fn primary_language(raw: &str) -> String {
    raw.trim()
        .split('-')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase()
}

#[derive(Clone, Copy)]
pub(crate) enum AudioFormat {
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

pub(crate) struct Dictation {
    pub bytes: Vec<u8>,
    pub format: AudioFormat,
    pub language: String,
}

pub(crate) struct Transcript {
    pub text: String,
    pub usage: Usage,
    pub request_id: Option<String>,
    pub effective_model: String,
}

#[async_trait::async_trait]
pub(crate) trait TranscriptionWire: std::any::Any + Send + Sync {
    fn base<'a>(&self, base: &'a str) -> &'a str {
        base
    }
    fn receipt_headers(&self) -> [&'static str; 2] {
        ["x-request-id", "request-id"]
    }
    async fn encode(
        &self,
        client: &reqwest::Client,
        endpoint: Url,
        credential: &str,
        model: String,
        input: Dictation,
    ) -> Result<(reqwest::RequestBuilder, String), InferenceError>;
}

pub(crate) fn multipart(
    request: reqwest::RequestBuilder,
    model: &str,
    input: Dictation,
    model_field: &'static str,
    language_field: &'static str,
) -> Result<reqwest::RequestBuilder, InferenceError> {
    let file = reqwest::multipart::Part::bytes(input.bytes)
        .file_name(format!("dictation.{}", input.format.extension()))
        .mime_str(input.format.mime())
        .map_err(|_| unavailable())?;
    let mut form = reqwest::multipart::Form::new()
        .text(model_field, model.to_owned())
        .part("file", file);
    if !input.language.is_empty() {
        form = form.text(language_field, input.language);
    }
    Ok(request.multipart(form))
}

pub(crate) fn authorized(
    client: &reqwest::Client,
    endpoint: Url,
    credential: &str,
) -> reqwest::RequestBuilder {
    let request = client.post(endpoint);
    if credential.is_empty() {
        request
    } else {
        request.bearer_auth(credential)
    }
}

pub(super) struct TranscriptionDriver {
    endpoint: Url,
    model: String,
    credential: String,
    protocol: &'static dyn TranscriptionWire,
}

impl TranscriptionDriver {
    pub fn new(
        base: &str,
        provider_type: &str,
        code: Option<&str>,
        model: &str,
        credential: String,
    ) -> Result<Self, InferenceError> {
        let protocol = adapters::audio_profile(code, base, provider_type)
            .find_map(|adapter| adapter.transcription)
            .or_else(|| {
                (provider_type == "openai_compatible")
                    .then_some(crate::modules::COMPATIBLE_TRANSCRIPTION)
            })
            .ok_or(InferenceError::Unavailable(
                "The model provider has no batch transcription adapter.",
            ))?;
        let endpoint = provider_resources::safe_endpoint(protocol.base(base))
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
        let (request, model) = self
            .protocol
            .encode(&client, self.endpoint, &self.credential, self.model, input)
            .await?;
        let response = request.send().await.map_err(|_| unavailable())?;
        if !response.status().is_success() {
            return Err(InferenceError::Provider(
                "The transcription provider rejected the request.",
            ));
        }
        let receipt_headers = self.protocol.receipt_headers();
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
pub(crate) fn extend(url: &mut Url, segments: &[&str]) -> Result<(), InferenceError> {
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

pub(crate) fn unavailable() -> InferenceError {
    InferenceError::Provider("The transcription provider did not return a usable response.")
}

#[cfg(test)]
#[path = "tests/audio_transport/mod.rs"]
mod tests;
