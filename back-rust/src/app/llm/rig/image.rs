use base64::{Engine, engine::general_purpose::STANDARD};
use futures_util::stream;
use rig_core::message::{DocumentMediaType, ImageMediaType, Message, UserContent};
use tracing::{Dispatch, dispatcher};

use crate::app::harness::contracts::{DriverStream, InferenceError};

// Bound each physical call at the established embedded runtime's default.
pub(crate) const MAX_RIG_IMAGE_BYTES: usize = 20_000_000;

enum MediaType {
    Image(ImageMediaType),
    Pdf,
    QuotedText,
}
struct Part {
    media_type: MediaType,
    bytes: Vec<u8>,
    offset: Option<usize>,
}
pub(crate) struct RigMedia {
    parts: Vec<Part>,
    pub(super) from_client: bool,
}

impl RigMedia {
    pub(super) fn estimated_context(&self) -> Option<usize> {
        self.parts.iter().try_fold(0usize, |total, part| {
            let size = match part.media_type {
                MediaType::QuotedText => part.bytes.len().checked_mul(6)?,
                MediaType::Image(_) | MediaType::Pdf => 4096,
            };
            total.checked_add(size)
        })
    }

    pub(in crate::app::llm) fn quoted(text: String) -> Self {
        Self {
            parts: vec![Part {
                media_type: MediaType::QuotedText,
                bytes: text.into_bytes(),
                offset: None,
            }],
            from_client: false,
        }
    }

    pub(in crate::app::llm) fn has_text(&self) -> bool {
        self.parts
            .iter()
            .any(|part| matches!(part.media_type, MediaType::QuotedText))
    }
    pub(crate) fn new(media_type: &str, bytes: Vec<u8>) -> Result<Self, InferenceError> {
        let media_type = match media_type {
            "image/png" => ImageMediaType::PNG,
            "image/jpeg" => ImageMediaType::JPEG,
            _ => {
                return Err(InferenceError::InvalidRequest(
                    "The provider image must be PNG or JPEG",
                ));
            }
        };
        if bytes.len() > MAX_RIG_IMAGE_BYTES {
            return Err(InferenceError::InvalidRequest(
                "The provider image exceeds the input size limit",
            ));
        }
        if ImageMediaType::sniff(&bytes) != Some(media_type.clone()) {
            return Err(InferenceError::InvalidRequest(
                "The provider image does not match its media type",
            ));
        }
        Ok(Self {
            parts: vec![Part {
                media_type: MediaType::Image(media_type),
                bytes,
                offset: None,
            }],
            from_client: false,
        })
    }

    pub(in crate::app::llm) fn pdf(bytes: Vec<u8>) -> Result<Self, InferenceError> {
        if bytes.len() > MAX_RIG_IMAGE_BYTES || !bytes.starts_with(b"%PDF-") {
            return Err(InferenceError::InvalidRequest("Invalid inline PDF"));
        }
        Ok(Self {
            parts: vec![Part {
                media_type: MediaType::Pdf,
                bytes,
                offset: None,
            }],
            from_client: false,
        })
    }

    pub(in crate::app::llm) fn has_pdf(&self) -> bool {
        self.parts
            .iter()
            .any(|part| matches!(part.media_type, MediaType::Pdf))
    }

    pub(in crate::app::llm) fn has_image(&self) -> bool {
        self.parts
            .iter()
            .any(|part| matches!(part.media_type, MediaType::Image(_)))
    }

    pub(in crate::app::llm) fn append(&mut self, next: Self) {
        self.parts.extend(next.parts);
    }

    pub(in crate::app::llm) fn from_authenticated_client(mut self) -> Self {
        self.from_client = true;
        self
    }

    pub(in crate::app::llm) fn at_offset(mut self, offset: usize) -> Self {
        self.parts[0].offset = Some(offset);
        self
    }

    pub(super) fn user_prompt(self, prompt: String) -> Result<Message, InferenceError> {
        let mut start = 0;
        let mut content = Vec::new();
        for part in self.parts {
            let end = part.offset.unwrap_or(prompt.len());
            let before = prompt
                .get(start..end)
                .ok_or(InferenceError::InvalidRequest(
                    "Invalid inline image position",
                ))?;
            start = end;
            if !before.is_empty() {
                content.push(UserContent::text(before.to_owned()));
            }
            content.push(match part.media_type {
                MediaType::Image(media_type) => {
                    UserContent::image_base64(STANDARD.encode(part.bytes), Some(media_type), None)
                }
                MediaType::Pdf => UserContent::document_base64(
                    STANDARD.encode(part.bytes),
                    Some(DocumentMediaType::PDF),
                ),
                MediaType::QuotedText => UserContent::text(
                    String::from_utf8(part.bytes).map_err(|_| InferenceError::Forbidden)?,
                ),
            });
        }
        let after = &prompt[start..];
        if !after.is_empty() {
            content.push(UserContent::text(after.to_owned()));
        }
        Ok(Message::User { content })
    }
}

pub(super) fn private_stream(open: impl FnOnce() -> DriverStream) -> DriverStream {
    // Rig's TRACE diagnostics can log whole wire bodies even with content telemetry disabled.
    // Isolate both encoding and incremental decoding from the caller's tracing dispatcher.
    let quiet = Dispatch::none();
    let mut reply = dispatcher::with_default(&quiet, open);
    Box::pin(stream::poll_fn(move |cx| {
        dispatcher::with_default(&quiet, || reply.as_mut().poll_next(cx))
    }))
}
