use super::error::WireError;
use url::Url;

pub fn primary_language(raw: &str) -> String {
    raw.trim()
        .split('-')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase()
}

#[derive(Clone, Copy)]
pub enum AudioFormat {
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

pub struct Dictation {
    pub bytes: Vec<u8>,
    pub format: AudioFormat,
    pub language: String,
}

#[async_trait::async_trait]
pub trait TranscriptionWire: std::any::Any + Send + Sync {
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
    ) -> Result<(reqwest::RequestBuilder, String), WireError>;
}

pub fn multipart(
    request: reqwest::RequestBuilder,
    model: &str,
    input: Dictation,
    model_field: &'static str,
    language_field: &'static str,
) -> Result<reqwest::RequestBuilder, WireError> {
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

pub fn authorized(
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

pub fn extend(url: &mut Url, segments: &[&str]) -> Result<(), WireError> {
    url.path_segments_mut()
        .map_err(|_| unavailable())?
        .pop_if_empty()
        .extend(segments.iter().copied());
    Ok(())
}

pub fn unavailable() -> WireError {
    WireError::Provider("The transcription provider did not return a usable response.")
}
