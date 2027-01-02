use super::geometry::Pixels;
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::Value;
use url::Url;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    InvalidInput,
    Unsupported,
    Unavailable,
    Uncertain,
    InvalidOutput,
    Rejected(u16),
}

/// The provider consumes a reference as bytes. It can accept formats that
/// the local decoder used for publishing generated files does not support.
pub struct Reference {
    bytes: Vec<u8>,
    media: String,
}

impl Reference {
    pub fn new(bytes: Vec<u8>, media: &str, name: &str) -> Result<Self, Error> {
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

    pub fn media_type(&self) -> &str {
        &self.media
    }

    pub fn extension(&self) -> &str {
        match self.media.as_str() {
            "image/jpeg" => "jpg",
            media => mime_guess::get_mime_extensions_str(media)
                .and_then(|list| list.first().copied())
                .unwrap_or("img"),
        }
    }

    pub fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }

    pub fn base64(&self) -> String {
        STANDARD.encode(&self.bytes)
    }
    pub fn data_url(&self) -> String {
        format!("data:{};base64,{}", self.media_type(), self.base64())
    }
}

pub struct Input {
    pub model: String,
    pub prompt: String,
    pub preferred: Option<Pixels>,
    pub sources: Vec<Reference>,
}

pub enum Body {
    Json(Url, Value),
    Multipart(Url, reqwest::multipart::Form),
}

pub fn path(mut base: Url, segments: &[&str]) -> Result<Url, Error> {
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
