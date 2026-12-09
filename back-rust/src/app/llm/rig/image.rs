use base64::{Engine, engine::general_purpose::STANDARD};
use futures_util::stream;
use rig_core::message::{ImageMediaType, Message, UserContent};
use tracing::{Dispatch, dispatcher};

use crate::app::agent::contracts::{DriverStream, InferenceError};

// Bound each physical call at the established embedded runtime's default.
pub(crate) const MAX_RIG_IMAGE_BYTES: usize = 20_000_000;

pub(crate) struct RigImage {
    media_type: ImageMediaType,
    bytes: Vec<u8>,
}

impl RigImage {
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
        Ok(Self { media_type, bytes })
    }

    pub(super) fn user_prompt(self, prompt: String) -> Message {
        Message::User {
            content: vec![
                UserContent::text(prompt),
                UserContent::image_base64(STANDARD.encode(self.bytes), Some(self.media_type), None),
            ],
        }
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
