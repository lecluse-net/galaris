//! Native image provider boundary. Callers must reserve and settle each
//! physical attempt in the canonical LLM journal, including a fallback.
use std::{io::Cursor, time::Duration};

use base64::{Engine, engine::general_purpose::STANDARD};
use image::{ImageFormat, ImageReader, Limits};
use serde_json::{Value, json};
use url::Url;

use super::dimensions::{Pixels, Selection};
use crate::{app::llm::provider_resources, bridge};

const MAX_IMAGE: usize = 32_000_000;
const MAX_RESPONSE: usize = MAX_IMAGE.div_ceil(3) * 4 + 2_000_000;
const MAX_SOURCE_TOTAL: usize = 64_000_000;
const MAX_PIXELS: u64 = 33_554_432;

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
}
impl Format {
    pub(crate) fn media_type(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
            Self::Webp => "image/webp",
        }
    }
    pub(crate) fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
            Self::Webp => "webp",
        }
    }
}

pub(crate) struct Source {
    bytes: Vec<u8>,
    format: Format,
    pub pixels: Pixels,
}

impl Source {
    /// Call in the I/O/CPU budget after File Share authenticates and bounds the
    /// source. The transport derives format from bytes, not URI metadata.
    pub(crate) fn parse(bytes: Vec<u8>) -> Result<Self, Error> {
        fn dimensions_allowed(width: u32, height: u32) -> bool {
            width > 0
                && height > 0
                && width <= 8192
                && height <= 8192
                && u64::from(width) * u64::from(height) <= MAX_PIXELS
        }
        if bytes.is_empty() || bytes.len() > MAX_IMAGE {
            return Err(Error::InvalidInput);
        }
        let image_format = image::guess_format(&bytes).map_err(|_| Error::InvalidInput)?;
        let format = match image_format {
            ImageFormat::Png => Format::Png,
            ImageFormat::Jpeg => Format::Jpeg,
            ImageFormat::WebP => Format::Webp,
            _ => return Err(Error::Unsupported),
        };
        let (width, height) = ImageReader::with_format(Cursor::new(&bytes), image_format)
            .into_dimensions()
            .map_err(|_| Error::InvalidInput)?;
        if !dimensions_allowed(width, height) {
            return Err(Error::InvalidInput);
        }
        let mut reader = ImageReader::with_format(Cursor::new(&bytes), image_format);
        let mut limits = Limits::default();
        limits.max_image_width = Some(8192);
        limits.max_image_height = Some(8192);
        limits.max_alloc = Some(192_000_000);
        reader.limits(limits);
        let decoded = reader.decode().map_err(|_| Error::InvalidInput)?;
        if (decoded.width(), decoded.height()) != (width, height) {
            return Err(Error::InvalidInput);
        }
        Ok(Self {
            bytes,
            format,
            pixels: Pixels::new(width, height),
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
    pub sources: Vec<Source>,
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
    HuggingFace,
    Fireworks,
}
impl Driver {
    pub(crate) fn for_provider(code: &str) -> Option<Self> {
        match code {
            "openai-api" | "openai" | "openai_compatible" => Some(Self::OpenAi),
            "openrouter" => Some(Self::OpenRouter),
            "gemini" => Some(Self::Gemini),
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
            || input.model.chars().count() > 255
            || input.model.chars().any(char::is_control)
            || input.prompt.trim().is_empty()
            || input.prompt.len() > 64_000
            || input.prompt.contains('\0')
            || input.preferred.is_some_and(|p| !p.valid())
            || input.sources.len() > 16
            || input
                .sources
                .iter()
                .map(|source| source.bytes.len())
                .sum::<usize>()
                > MAX_SOURCE_TOTAL
            || credential.trim().is_empty()
        {
            return Err(Error::InvalidInput);
        }
        let base = provider_resources::safe_endpoint(base).map_err(|_| Error::InvalidInput)?;
        let preferred = input.preferred;
        let (body, selected) = match self {
            Self::OpenAi => bridge::openai::native_image::prepare(base, input)?,
            Self::OpenRouter => bridge::openrouter::native_image::prepare(base, input)?,
            Self::Gemini => bridge::google::native_image::prepare(base, input)?,
            Self::HuggingFace => bridge::huggingface::native_image::prepare(input)?,
            Self::Fireworks => bridge::fireworks::native_image::prepare(base, input)?,
        };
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

async fn read_bounded(mut response: reqwest::Response, limit: usize) -> Result<Vec<u8>, Error> {
    if response.content_length().is_some_and(|n| n > limit as u64) {
        return Err(Error::InvalidOutput);
    }
    let mut buffer = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| Error::Uncertain)? {
        if chunk.len() > limit - buffer.len() {
            return Err(Error::InvalidOutput);
        }
        buffer.extend_from_slice(&chunk);
    }
    Ok(buffer)
}

fn response_id(headers: &reqwest::header::HeaderMap) -> Option<String> {
    headers
        .get("x-request-id")
        .and_then(|v| v.to_str().ok())
        .filter(|v| !v.is_empty() && v.len() <= 255)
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
            bridge::openrouter::native_image::apply_advertised_size(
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
        let request = if driver == Driver::Gemini {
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
            .timeout(Duration::from_secs(900))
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
                // Read bounded evidence only. Never return the provider error body.
                let raw = read_bounded(response, 128_000).await?;
                if bridge::openrouter::native_image::resolution_rejected(&raw) {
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
        let declared = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.split(';').next())
            .map(str::trim)
            .unwrap_or_default()
            .to_ascii_lowercase();
        let binary = matches!(driver, Driver::HuggingFace | Driver::Fireworks);
        let limit = if binary {
            MAX_IMAGE
        } else {
            MAX_RESPONSE
        };
        let raw = read_bounded(response, limit).await?;
        let (bytes, usage) = if binary {
            if !matches!(declared.as_str(), "image/png" | "image/jpeg" | "image/webp") {
                return Err(Error::InvalidOutput);
            }
            (raw, json!({}))
        } else {
            let reply: Value = serde_json::from_slice(&raw).map_err(|_| Error::InvalidOutput)?;
            let (encoded, usage) = if driver == Driver::Gemini {
                bridge::google::native_image::image_from_reply(&reply)?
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
mod tests;
