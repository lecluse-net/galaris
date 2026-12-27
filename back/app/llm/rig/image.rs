use base64::{Engine, engine::general_purpose::STANDARD};
use futures_util::stream;
use rig_core::message::{
    DocumentMediaType, ImageDetail, ImageMediaType, Message, ToolResultContent, UserContent,
};
use tracing::{Dispatch, dispatcher};

use crate::app::harness::contracts::{DriverStream, InferenceError};

enum MediaType {
    Image(ImageMediaType),
    Pdf,
    QuotedText,
}
struct Part {
    media_type: MediaType,
    bytes: Vec<u8>,
    offset: Option<usize>,
    user_turn: Option<usize>,
    tool_call: Option<String>,
    detail: Option<ImageDetail>,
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
                user_turn: None,
                tool_call: None,
                detail: None,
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
            "image/gif" => ImageMediaType::GIF,
            "image/webp" => ImageMediaType::WEBP,
            _ => {
                return Err(InferenceError::InvalidRequest(
                    "Unsupported provider image format",
                ));
            }
        };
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
                user_turn: None,
                tool_call: None,
                detail: None,
            }],
            from_client: false,
        })
    }

    pub(in crate::app::llm) fn pdf(bytes: Vec<u8>) -> Result<Self, InferenceError> {
        if !bytes.starts_with(b"%PDF-") {
            return Err(InferenceError::InvalidRequest("Invalid inline PDF"));
        }
        Ok(Self {
            parts: vec![Part {
                media_type: MediaType::Pdf,
                bytes,
                offset: None,
                user_turn: None,
                tool_call: None,
                detail: None,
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

    pub(in crate::app::llm) fn for_turn(
        mut self,
        turn: Option<usize>,
        tool_call: Option<String>,
        detail: Option<ImageDetail>,
    ) -> Self {
        self.parts[0].user_turn = turn;
        self.parts[0].tool_call = tool_call;
        self.parts[0].detail = detail;
        self
    }

    /// Apply media after the client tool history has been assembled. Tool
    /// results are also User messages in Rig, but have no text turn index.
    pub(super) fn attach(
        self,
        messages: &mut [std::sync::Arc<Message>],
    ) -> Result<(), InferenceError> {
        let indices: Vec<_> = messages.iter().enumerate().filter_map(|(i, message)| {
            matches!(message.as_ref(), Message::User { content } if matches!(content.as_slice(), [UserContent::Text(_)])).then_some(i)
        }).collect();
        let mut groups = std::collections::BTreeMap::<usize, Vec<Part>>::new();
        let mut tools = std::collections::BTreeMap::<String, Vec<Part>>::new();
        for part in self.parts {
            if let Some(call) = &part.tool_call {
                tools.entry(call.clone()).or_default().push(part);
                continue;
            }
            let position = match part.user_turn {
                Some(index) => indices.get(index),
                None => indices.last(),
            }
            .ok_or(InferenceError::InvalidRequest("Missing media text turn"))?;
            groups.entry(*position).or_default().push(part);
        }
        if !tools.is_empty() {
            for message in messages.iter_mut() {
                if !matches!(message.as_ref(), Message::User { content } if content.iter().any(|c| matches!(c, UserContent::ToolResult(_))))
                {
                    continue;
                }
                let Message::User { content } = std::sync::Arc::make_mut(message) else {
                    continue;
                };
                for block in content {
                    let UserContent::ToolResult(result) = block else {
                        continue;
                    };
                    let Some(parts) = tools.remove(result.call.wire().as_ref()) else {
                        continue;
                    };
                    let [ToolResultContent::Text(text)] = result.content.as_slice() else {
                        return Err(InferenceError::Forbidden);
                    };
                    let media = Self {
                        parts,
                        from_client: self.from_client,
                    };
                    let Message::User { content } = media.user_prompt(text.text.clone())? else {
                        return Err(InferenceError::Forbidden);
                    };
                    result.content = content
                        .into_iter()
                        .map(|part| match part {
                            UserContent::Text(text) => Ok(ToolResultContent::Text(text)),
                            UserContent::Image(image) => Ok(ToolResultContent::Image(image)),
                            _ => Err(InferenceError::Forbidden),
                        })
                        .collect::<Result<Vec<_>, _>>()?;
                }
            }
            if !tools.is_empty() {
                return Err(InferenceError::InvalidRequest(
                    "Missing tool result for inline media",
                ));
            }
        }
        for (index, parts) in groups {
            let Message::User { content } = messages[index].as_ref() else {
                return Err(InferenceError::Forbidden);
            };
            let [UserContent::Text(text)] = content.as_slice() else {
                return Err(InferenceError::Forbidden);
            };
            let media = Self {
                parts,
                from_client: self.from_client,
            };
            messages[index] = std::sync::Arc::new(media.user_prompt(text.text.clone())?);
        }
        Ok(())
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
                    UserContent::image_base64(STANDARD.encode(part.bytes), Some(media_type), part.detail)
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
