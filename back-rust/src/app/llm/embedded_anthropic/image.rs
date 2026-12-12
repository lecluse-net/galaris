use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::app::harness::contracts::InferenceError;

pub(crate) const MAX_CLAUDE_IMAGE_BYTES: usize = 1_000_000;

/// Bytes materialized in memory for one attempt. Only the stamp may be signed.
pub(crate) struct ClaudeInputImage {
    stamp: ImageStamp,
    data: String,
}

impl ClaudeInputImage {
    pub(crate) fn new(media_type: &str, bytes: Vec<u8>) -> Result<Self, InferenceError> {
        let mime = ImageMime::parse(media_type).ok_or(InferenceError::InvalidRequest(
            "Claude accepts a PNG or JPEG Chat image.",
        ))?;
        if bytes.len() > MAX_CLAUDE_IMAGE_BYTES || !bytes.starts_with(mime.signature()) {
            return Err(InferenceError::InvalidRequest(
                "The Chat image does not match the admitted image limits.",
            ));
        }
        Ok(Self {
            stamp: ImageStamp {
                mime,
                size: bytes.len(),
                sha256: Sha256::digest(&bytes).into(),
            },
            data: STANDARD.encode(bytes),
        })
    }

    pub(super) fn stamp(&self) -> ImageStamp {
        self.stamp
    }

    pub(crate) fn content_block(&self) -> Value {
        json!({
            "type": "image",
            "source": {"type": "base64", "media_type": self.stamp.mime.media_type(), "data": self.data},
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ImageStamp {
    mime: ImageMime,
    size: usize,
    sha256: [u8; 32],
}

impl ImageStamp {
    pub(super) fn is_bounded(self) -> bool {
        (self.mime.signature().len()..=MAX_CLAUDE_IMAGE_BYTES).contains(&self.size)
    }

    pub(super) async fn check_manifest(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        file_id: Uuid,
    ) -> Result<(), InferenceError> {
        let row: Option<(String, i64, String)> = sqlx::query_as(
            "SELECT media_type, size_bytes, sha256 FROM public.files
             WHERE id=$1 AND backend='disk' AND deleted_at IS NULL AND purged_at IS NULL FOR SHARE",
        )
        .bind(file_id)
        .fetch_optional(&mut **transaction)
        .await
        .map_err(|_| InferenceError::Storage)?;
        let (mime, size, hash) = row.ok_or(InferenceError::Forbidden)?;
        let mime = mime.split(';').next().unwrap_or_default().trim();
        let mut digest = [0; 32];
        if !self.is_bounded()
            || !mime.eq_ignore_ascii_case(self.mime.media_type())
            || usize::try_from(size).ok() != Some(self.size)
            || hex::decode_to_slice(hash, &mut digest).is_err()
            || digest != self.sha256
        {
            return Err(InferenceError::Forbidden);
        }
        Ok(())
    }

    fn matches_block(&self, block: &Map<String, Value>) -> bool {
        if !self.is_bounded()
            || !block
                .keys()
                .all(|key| matches!(key.as_str(), "type" | "source" | "cache_control"))
            || block
                .get("cache_control")
                .is_some_and(|value| !sdk_cache_control(value))
        {
            return false;
        }
        let Some(source) = block.get("source").and_then(Value::as_object) else {
            return false;
        };
        let Some(data) = source.get("data").and_then(Value::as_str) else {
            return false;
        };
        source.len() == 3
            && source.get("type").is_some_and(|kind| kind == "base64")
            && source
                .get("media_type")
                .is_some_and(|mime| mime == self.mime.media_type())
            && data.len() == self.size.div_ceil(3) * 4
            && STANDARD.decode(data).is_ok_and(|bytes| {
                bytes.len() == self.size
                    && bytes.starts_with(self.mime.signature())
                    && Sha256::digest(bytes)[..] == self.sha256
            })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
enum ImageMime {
    #[serde(rename = "image/png")]
    Png,
    #[serde(rename = "image/jpeg")]
    Jpeg,
}

impl ImageMime {
    fn parse(value: &str) -> Option<Self> {
        match value {
            "image/png" => Some(Self::Png),
            "image/jpeg" => Some(Self::Jpeg),
            _ => None,
        }
    }

    fn media_type(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
        }
    }

    fn signature(self) -> &'static [u8] {
        match self {
            Self::Png => b"\x89PNG\r\n\x1a\n",
            Self::Jpeg => b"\xff\xd8\xff",
        }
    }
}

fn sdk_cache_control(value: &Value) -> bool {
    value.as_object().is_some_and(|fields| {
        fields
            .keys()
            .all(|key| matches!(key.as_str(), "type" | "ttl"))
            && value["type"] == "ephemeral"
            && fields
                .get("ttl")
                .is_none_or(|ttl| matches!(ttl.as_str(), Some("5m" | "1h")))
    })
}

pub(super) fn verify_body(
    body: &mut Map<String, Value>,
    expected: Option<&ImageStamp>,
) -> Result<(), InferenceError> {
    let denied = InferenceError::Forbidden;
    if body.get("system").is_some_and(contains_native_media) {
        return Err(denied);
    }
    let messages = body
        .get_mut("messages")
        .and_then(Value::as_array_mut)
        .ok_or(denied)?;
    let mut matched = false;
    for message in messages {
        if !contains_native_media(message) {
            continue;
        }
        let stamp = expected.ok_or(denied)?;
        if message["role"] != "user" || is_native_media_block(message) {
            return Err(denied);
        }
        let blocks = message
            .get_mut("content")
            .and_then(Value::as_array_mut)
            .ok_or(denied)?;
        if !blocks.iter().any(|block| {
            block["type"] == "text"
                && block["text"]
                    .as_str()
                    .is_some_and(|text| !text.trim().is_empty())
        }) {
            return Err(denied);
        }
        for value in blocks {
            if !contains_native_media(value) {
                continue;
            }
            if matched || value["type"] != "image" {
                return Err(denied);
            }
            let block = value.as_object_mut().ok_or(denied)?;
            if !stamp.matches_block(block) {
                return Err(denied);
            }
            // Claude adds a prompt-cache breakpoint to the last input block.
            // The authorized Chat bytes are transient on this channel.
            block.remove("cache_control");
            matched = true;
        }
    }
    if matched != expected.is_some() {
        return Err(denied);
    }
    Ok(())
}

fn contains_native_media(content: &Value) -> bool {
    match content {
        Value::Array(blocks) => blocks.iter().any(contains_native_media),
        Value::Object(block) => {
            is_native_media_block(content)
                || block.get("content").is_some_and(contains_native_media)
        }
        _ => false,
    }
}

fn is_native_media_block(content: &Value) -> bool {
    matches!(
        content.get("type").and_then(Value::as_str),
        Some("image" | "document")
    )
}
