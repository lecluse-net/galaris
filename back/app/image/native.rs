//! Native image provider boundary. Callers must reserve and settle each
//! physical attempt in the canonical LLM journal, including a fallback.
use std::io::Cursor;

use base64::{Engine, engine::general_purpose::STANDARD};
use image::{ImageFormat, ImageReader, Limits};
use serde_json::{Value, json};
use url::Url;

use super::dimensions::{Pixels, Selection};
use crate::{app::llm::provider_resources, core::events::Reply};

type Prepare = fn(Url, Input) -> Result<(Body, Option<Selection>), Error>;
type Decode = fn(&Value) -> Result<(&str, Value), Error>;

pub(crate) struct Adapters {
    pub openai: Prepare,
    pub openrouter: Prepare,
    pub gemini: Prepare,
    pub mammouth: Prepare,
    pub huggingface: Prepare,
    pub fireworks: Prepare,
    pub gemini_reply: Decode,
    pub mammouth_reply: Decode,
    pub sizes: &'static [super::dimensions::SizeResolver],
    pub advertised_size: for<'a> fn(
        &'a reqwest::Client, &'a Url, &'a str, Pixels, &'a mut Value,
    ) -> Reply<'a, ()>,
    pub resolution_rejected: fn(&[u8]) -> bool,
}

pub(crate) static ADAPTERS: std::sync::OnceLock<Adapters> = std::sync::OnceLock::new();

pub(super) fn adapters() -> &'static Adapters {
    #[cfg(test)]
    crate::bind_domain_adapters();
    ADAPTERS.get().expect("Image provider bindings")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Error {
    InvalidInput,
    Unsupported,
    Unavailable,
    Uncertain,
    InvalidOutput,
    Rejected(u16),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Format {
    Png,
    Jpeg,
    Webp,
    Gif,
    Bmp,
}
impl Format {
    pub(crate) fn media_type(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
            Self::Webp => "image/webp",
            Self::Gif => "image/gif",
            Self::Bmp => "image/bmp",
        }
    }
    pub(crate) fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
            Self::Webp => "webp",
            Self::Gif => "gif",
            Self::Bmp => "bmp",
        }
    }
}

pub(crate) struct Source {
    bytes: Vec<u8>,
    format: Format,
    pub pixels: Pixels,
}

impl Source {
    /// A generated file needs a genuine image and dimensions for publication.
    /// Use the actual memory capacity of the process for decoder allocations.
    pub(crate) fn parse(bytes: Vec<u8>) -> Result<Self, Error> {
        let kind = image::guess_format(&bytes).map_err(|_| Error::InvalidInput)?;
        let capacity = crate::core::allocation_capacity() as u64;
        let (format, pixels) = if kind == ImageFormat::Gif {
            let mut options = gif::DecodeOptions::new();
            options.set_memory_limit(gif::MemoryLimit::Bytes(
                capacity.try_into().map_err(|_| Error::InvalidInput)?,
            ));
            let mut decoder = options
                .read_info(Cursor::new(&bytes))
                .map_err(|_| Error::InvalidInput)?;
            let pixels = Pixels::new(decoder.width().into(), decoder.height().into());
            decoder
                .read_next_frame()
                .map_err(|_| Error::InvalidInput)?
                .ok_or(Error::InvalidInput)?;
            (Format::Gif, pixels)
        } else {
            let format = match kind {
                ImageFormat::Png => Format::Png,
                ImageFormat::Jpeg => Format::Jpeg,
                ImageFormat::WebP => Format::Webp,
                ImageFormat::Bmp => Format::Bmp,
                _ => return Err(Error::Unsupported),
            };
            let mut reader = ImageReader::with_format(Cursor::new(&bytes), kind);
            let mut limits = Limits::no_limits();
            limits.max_alloc = Some(capacity);
            reader.limits(limits);
            let decoded = reader.decode().map_err(|_| Error::InvalidInput)?;
            (format, Pixels::new(decoded.width(), decoded.height()))
        };
        if !pixels.valid() {
            return Err(Error::InvalidInput);
        }
        Ok(Self {
            bytes,
            format,
            pixels,
        })
    }

    pub(crate) fn media_type(&self) -> &'static str {
        self.format.media_type()
    }
    pub(crate) fn extension(&self) -> &'static str {
        self.format.extension()
    }
    pub(crate) fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }
}

/// The provider consumes a reference as bytes. It can accept formats that
/// the local decoder used for publishing generated files does not support.
pub(crate) struct Reference {
    bytes: Vec<u8>,
    media: String,
}

impl Reference {
    pub(crate) fn new(bytes: Vec<u8>, media: &str, name: &str) -> Result<Self, Error> {
        if bytes.is_empty() {
            return Err(Error::InvalidInput);
        }
        let detected = image::guess_format(&bytes)
            .ok()
            .map(|kind| kind.to_mime_type());
        let declared = media
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let inferred = mime_guess::from_path(name).first_raw();
        let media = [detected, Some(declared.as_str()), inferred]
            .into_iter()
            .flatten()
            .find(|mime| {
                mime.strip_prefix("image/").is_some_and(|part| {
                    !part.is_empty()
                        && part
                            .bytes()
                            .all(|c| c.is_ascii_alphanumeric() || b"!#$&^_.+-".contains(&c))
                })
            })
            .ok_or(Error::InvalidInput)?;
        Ok(Self {
            bytes,
            media: media.into(),
        })
    }

    pub(crate) fn media_type(&self) -> &str {
        &self.media
    }

    pub(crate) fn extension(&self) -> &str {
        match self.media.as_str() {
            "image/jpeg" => "jpg",
            media => mime_guess::get_mime_extensions_str(media)
                .and_then(|list| list.first().copied())
                .unwrap_or("img"),
        }
    }

    pub(crate) fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }

    pub(crate) fn base64(&self) -> String {
        STANDARD.encode(&self.bytes)
    }
    pub(crate) fn data_url(&self) -> String {
        format!("data:{};base64,{}", self.media_type(), self.base64())
    }
}

pub(crate) struct Input {
    pub model: String,
    pub prompt: String,
    pub preferred: Option<Pixels>,
    pub sources: Vec<Reference>,
}

pub(crate) struct Output {
    pub image: Source,
    pub usage: Value,
    pub upstream_request_id: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Driver {
    OpenAi,
    OpenRouter,
    Gemini,
    Mammouth,
    HuggingFace,
    Fireworks,
}
impl Driver {
    pub(crate) fn for_provider(code: &str) -> Option<Self> {
        match code {
            "openai-api" | "openai" | "openai_compatible" => Some(Self::OpenAi),
            "openrouter" => Some(Self::OpenRouter),
            "gemini" => Some(Self::Gemini),
            "mammouth" => Some(Self::Mammouth),
            "huggingface" => Some(Self::HuggingFace),
            "fireworks" => Some(Self::Fireworks),
            _ => None,
        }
    }

    pub(crate) fn prepare(
        self,
        base: &str,
        credential: String,
        input: Input,
    ) -> Result<Attempt, Error> {
        if input.model.trim().is_empty()
            || input.model.chars().any(char::is_control)
            || input.prompt.trim().is_empty()
            || input.prompt.contains('\0')
            || input.preferred.is_some_and(|p| !p.valid())
        {
            return Err(Error::InvalidInput);
        }
        let base = provider_resources::safe_endpoint(base).map_err(|_| Error::InvalidInput)?;
        let preferred = input.preferred;
        let adapters = adapters();
        let prepare = match self {
            Self::OpenAi => adapters.openai,
            Self::OpenRouter => adapters.openrouter,
            Self::Gemini => adapters.gemini,
            Self::Mammouth => adapters.mammouth,
            Self::HuggingFace => adapters.huggingface,
            Self::Fireworks => adapters.fireworks,
        };
        let (body, selected) = prepare(base, input)?;
        Ok(Attempt {
            driver: self,
            body,
            credential,
            selected,
            preferred,
            used_fallback: false,
        })
    }
}

pub(crate) enum Body {
    Json(Url, Value),
    Multipart(Url, reqwest::multipart::Form),
}

pub(crate) struct Attempt {
    driver: Driver,
    body: Body,
    credential: String,
    pub selected: Option<Selection>,
    preferred: Option<Pixels>,
    used_fallback: bool,
}

pub(crate) enum Outcome {
    Generated(Output),
    /// The provider explicitly refused the resolution before submission.
    /// This is a new physical call, and only the accounting owner can send it.
    RetryWithoutResolution(Attempt),
}

pub(crate) fn path(mut base: Url, segments: &[&str]) -> Result<Url, Error> {
    if segments
        .iter()
        .any(|segment| matches!(*segment, "" | "." | ".."))
    {
        return Err(Error::InvalidInput);
    }
    base.path_segments_mut()
        .map_err(|_| Error::InvalidInput)?
        .pop_if_empty()
        .extend(segments.iter().copied());
    Ok(base)
}

async fn read_response(mut response: reqwest::Response) -> Result<Vec<u8>, Error> {
    let mut buffer = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| Error::Uncertain)? {
        buffer
            .try_reserve(chunk.len())
            .map_err(|_| Error::Unavailable)?;
        buffer.extend_from_slice(&chunk);
    }
    Ok(buffer)
}

fn response_id(headers: &reqwest::header::HeaderMap) -> Option<String> {
    headers
        .get("x-request-id")
        .and_then(|v| v.to_str().ok())
        .filter(|v| !v.is_empty() && v.chars().count() <= 300)
        .filter(|v| !v.chars().any(char::is_control))
        .map(str::to_owned)
}

impl Attempt {
    /// Exactly one POST. No implicit retries for transport errors, timeouts,
    /// malformed bodies or unrecognized rejections.
    pub(crate) async fn send(self) -> Result<Outcome, Error> {
        let client = provider_resources::client().map_err(|_| Error::Unavailable)?;
        let Attempt {
            driver,
            body,
            credential,
            selected,
            preferred,
            used_fallback,
        } = self;
        // Discovery is read-only and happens after admission commits, outside
        // the transaction that locked the account and selected the model.
        let mut body = body;
        if driver == Driver::OpenRouter
            && selected.is_none()
            && let Some(requested) = preferred
            && let Body::Json(endpoint, payload) = &mut body
        {
            (adapters().advertised_size)(
                &client,
                endpoint,
                &credential,
                requested,
                payload,
            )
            .await;
        }
        let (request, original) = match body {
            Body::Json(endpoint, body) => (
                client.post(endpoint.clone()).json(&body),
                Some((endpoint, body)),
            ),
            Body::Multipart(endpoint, form) => (client.post(endpoint).multipart(form), None),
        };
        let request = if credential.trim().is_empty() {
            request
        } else if driver == Driver::Gemini {
            request.header("x-goog-api-key", &credential)
        } else {
            request.bearer_auth(&credential)
        };
        let request = if driver == Driver::Fireworks {
            request.header(reqwest::header::ACCEPT, "image/png")
        } else {
            request
        };
        let response = request
            .send()
            .await
            .map_err(|_| Error::Uncertain)?;
        let status = response.status();
        if !status.is_success() {
            if status.as_u16() == 400
                && driver == Driver::OpenRouter
                && !used_fallback
                && let Some((endpoint, mut body)) = original
                && body.get("resolution").is_some()
            {
                // Never return the provider error body.
                let raw = read_response(response).await?;
                if (adapters().resolution_rejected)(&raw) {
                    body.as_object_mut()
                        .ok_or(Error::InvalidInput)?
                        .remove("resolution");
                    return Ok(Outcome::RetryWithoutResolution(Self {
                        driver,
                        body: Body::Json(endpoint, body),
                        credential,
                        selected: None,
                        preferred: None,
                        used_fallback: true,
                    }));
                }
                return Err(Error::Rejected(400));
            }
            return Err(
                if status.is_client_error() && !matches!(status.as_u16(), 408 | 409 | 425 | 429) {
                    Error::Rejected(status.as_u16())
                } else {
                    Error::Uncertain
                },
            );
        }
        let id = response_id(response.headers());
        let raw = read_response(response).await?;
        let (bytes, usage) = if matches!(driver, Driver::HuggingFace | Driver::Fireworks) {
            (raw, json!({}))
        } else {
            let reply: Value = serde_json::from_slice(&raw).map_err(|_| Error::InvalidOutput)?;
            let (encoded, usage) = if driver == Driver::Gemini {
                (adapters().gemini_reply)(&reply)?
            } else if driver == Driver::Mammouth {
                (adapters().mammouth_reply)(&reply)?
            } else {
                let data = reply["data"][0]["b64_json"]
                    .as_str()
                    .ok_or(Error::InvalidOutput)?;
                (
                    data,
                    reply["usage"]
                        .as_object()
                        .map_or_else(|| json!({}), |_| reply["usage"].clone()),
                )
            };
            (
                STANDARD.decode(encoded).map_err(|_| Error::InvalidOutput)?,
                usage,
            )
        };
        let image = tokio::task::spawn_blocking(move || Source::parse(bytes))
            .await
            .map_err(|_| Error::InvalidOutput)?
            .map_err(|_| Error::InvalidOutput)?;
        Ok(Outcome::Generated(Output {
            image,
            usage,
            upstream_request_id: id,
        }))
    }
}

#[cfg(test)]
#[path = "tests/native/mod.rs"]
mod tests;
