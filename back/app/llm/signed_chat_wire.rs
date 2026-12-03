//! Bounded, tool-free Chat Completions wire shared by signed provider calls.

use galaris_runtime_protocol::sse::Decoder;
use serde_json::{Value, json};

const MAX_SSE_EVENT: usize = 256 * 1024;
const MAX_CHOICES: usize = 8;

#[derive(Debug)]
pub enum InputFault {
    Invalid(&'static str),
    Unsupported,
}

pub struct Input {
    pub(super) model: String,
    pub(super) prompt: String,
    pub(super) instructions: String,
    pub(super) body: Value,
    pub(super) count: usize,
    pub(super) stream: bool,
}

impl Input {
    pub fn parse(body: Value) -> Result<Self, InputFault> {
        use InputFault::{Invalid, Unsupported};
        let fields = body.as_object().ok_or(Invalid("Invalid Chat JSON."))?;
        if fields.keys().any(|key| {
            !matches!(
                key.as_str(),
                "model"
                    | "messages"
                    | "n"
                    | "stream"
                    | "stream_options"
                    | "max_tokens"
                    | "max_completion_tokens"
                    | "temperature"
                    | "top_p"
                    | "frequency_penalty"
                    | "presence_penalty"
                    | "stop"
                    | "seed"
            )
        }) {
            return Err(Unsupported);
        }
        let model = body["model"]
            .as_str()
            .filter(|s| {
                !s.is_empty()
                    && s.len() <= 100
                    && s.bytes()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.'))
            })
            .ok_or(Invalid("Invalid Chat model code."))?;
        let messages = body["messages"]
            .as_array()
            .filter(|items| !items.is_empty() && items.len() <= 192)
            .ok_or(Invalid("The Chat message list is missing or too large."))?;
        let stream = match fields.get("stream") {
            Some(value) => value
                .as_bool()
                .ok_or(Invalid("Invalid Chat stream flag."))?,
            None => false,
        };
        let count = match fields.get("n") {
            Some(value) => value
                .as_u64()
                .and_then(|n| usize::try_from(n).ok())
                .filter(|n| (1..=MAX_CHOICES).contains(n))
                .ok_or(Unsupported)?,
            None => 1,
        };
        if let Some(options) = fields.get("stream_options")
            && (!stream
                || !options.as_object().is_some_and(|options| {
                    options
                        .iter()
                        .all(|(key, value)| key == "include_usage" && value.is_boolean())
                }))
        {
            return Err(Unsupported);
        }
        let mut prompt = None;
        let mut instructions = Vec::new();
        let mut length: usize = 0;
        for item in messages {
            let Some(fields) = item.as_object() else {
                return Err(Unsupported);
            };
            if fields
                .keys()
                .any(|key| !matches!(key.as_str(), "role" | "content"))
            {
                return Err(Unsupported);
            }
            let content = item["content"]
                .as_str()
                .filter(|s| !s.contains('\0'))
                .ok_or(Unsupported)?;
            length = length.saturating_add(content.len());
            if length > 96 * 1024 {
                return Err(Invalid("The Chat message list is too large."));
            }
            match item["role"].as_str() {
                Some("user") => prompt = Some(content),
                Some("system" | "developer") => instructions.push(content),
                Some("assistant") => {}
                _ => return Err(Unsupported),
            }
        }
        Ok(Self {
            model: model.to_owned(),
            prompt: prompt
                .ok_or(Invalid("A Chat user message is required."))?
                .to_owned(),
            instructions: instructions.join("\n"),
            body,
            count,
            stream,
        })
    }
}

pub struct Receipt {
    pub(super) finish_reason: String,
    pub(super) request_id: Option<String>,
    pub(super) usage: Option<Value>,
    pub(super) raw: Value,
}

pub struct JsonReply {
    pub body: Value,
    pub receipt: Receipt,
    pub(super) text: String,
}

pub struct Frame {
    pub wire: Vec<u8>,
    pub terminal: Option<Receipt>,
    pub(super) delta: Option<String>,
    pub(super) closing: bool,
}

pub struct ChatSse {
    decoder: Decoder,
    state: Choices,
}

struct Choices {
    done: bool,
    reasons: Vec<Option<String>>,
    usage: Option<Value>,
    id: Option<String>,
}

fn finish_reason(value: &Value) -> Result<Option<&str>, &'static str> {
    match value.as_str() {
        Some(reason @ ("stop" | "length" | "content_filter")) => Ok(Some(reason)),
        None if value.is_null() => Ok(None),
        _ => Err("Unsupported signed Chat finish reason."),
    }
}

fn content(message: &Value) -> Result<Option<&str>, &'static str> {
    if !message.is_object()
        || !message["tool_calls"].is_null()
        || !message["function_call"].is_null()
    {
        return Err("The signed provider returned a non-text Chat choice.");
    }
    match &message["content"] {
        Value::Null => Ok(None),
        Value::String(value) => Ok(Some(value)),
        _ => Err("The signed provider returned non-text Chat content."),
    }
}

impl Choices {
    fn new(count: usize) -> Self {
        Self {
            done: false,
            reasons: vec![None; count],
            usage: None,
            id: None,
        }
    }

    fn accept(&mut self, frame: &Value, stream: bool) -> Result<Option<String>, &'static str> {
        if self.done || !frame.is_object() || !frame["error"].is_null() {
            return Err("Invalid signed Chat reply.");
        }
        if let Some(id) = frame["id"].as_str() {
            if (!id.is_empty() && id.len() <= 300) && self.id.as_deref().is_none_or(|old| old == id)
            {
                self.id = Some(id.to_owned());
            } else {
                return Err("The signed Chat reply changed its request identity.");
            }
        }
        if frame["usage"].is_object() {
            if self
                .usage
                .as_ref()
                .is_some_and(|previous| previous != &frame["usage"])
            {
                return Err("The signed Chat reply changed its accounting receipt.");
            }
            self.usage = Some(frame["usage"].clone());
        }
        let list = frame["choices"]
            .as_array()
            .filter(|list| {
                list.len() <= self.reasons.len()
                    && (!list.is_empty() || stream && frame["usage"].is_object())
            })
            .ok_or("Invalid signed Chat choice list.")?;
        let mut primary = None;
        let mut seen = [false; MAX_CHOICES];
        for choice in list {
            let index = choice["index"]
                .as_u64()
                .and_then(|i| usize::try_from(i).ok())
                .filter(|i| *i < self.reasons.len())
                .ok_or("Invalid signed Chat choice index.")?;
            if std::mem::replace(&mut seen[index], true) {
                return Err("Duplicate signed Chat choice index.");
            }
            let value = &choice[if stream { "delta" } else { "message" }];
            let text = content(value)?;
            let reason = finish_reason(&choice["finish_reason"])?;
            if self.reasons[index].is_some() {
                return Err("The signed provider sent data after a Chat choice ended.");
            }
            self.reasons[index] = reason.map(str::to_owned);
            if index == 0 {
                primary = text.filter(|text| !text.is_empty()).map(str::to_owned);
            }
        }
        Ok(primary)
    }

    fn complete(&mut self, raw: Option<Value>) -> Result<Receipt, &'static str> {
        if self.done || self.reasons.iter().any(Option::is_none) {
            return Err("The signed Chat reply did not finish its choices.");
        }
        self.done = true;
        let finish_reason = self.reasons[0]
            .clone()
            .ok_or("Missing signed Chat primary choice.")?;
        Ok(Receipt {
            raw: raw.unwrap_or_else(
                || json!({"id": self.id, "finish_reason": finish_reason, "usage": self.usage}),
            ),
            finish_reason,
            request_id: self.id.take(),
            usage: self.usage.take(),
        })
    }
}

impl ChatSse {
    pub(super) fn new(count: usize) -> Self {
        Self {
            decoder: Decoder::default(),
            state: Choices::new(count),
        }
    }

    pub fn push(&mut self, bytes: &[u8]) -> (Vec<Frame>, Result<(), &'static str>) {
        let mut frames = Vec::new();
        let state = &mut self.state;
        let result = self.decoder.push(bytes, |data, event| {
            if state.done
                || data.len() > MAX_SSE_EVENT
                || !(event.is_empty() || event == b"message")
            {
                return Err("Invalid signed Chat event.");
            }
            let text = std::str::from_utf8(data)
                .map_err(|_| "Invalid signed Chat event encoding.")?
                .trim();
            if text == "[DONE]" {
                frames.push(Frame {
                    wire: b"data: [DONE]\n\n".to_vec(),
                    terminal: Some(state.complete(None)?),
                    delta: None,
                    closing: true,
                });
            } else if !text.is_empty() {
                let frame: Value =
                    serde_json::from_str(text).map_err(|_| "Invalid signed Chat event JSON.")?;
                let delta = state.accept(&frame, true)?;
                let mut wire = b"data: ".to_vec();
                serde_json::to_writer(&mut wire, &frame)
                    .map_err(|_| "Invalid signed Chat event JSON.")?;
                wire.extend_from_slice(b"\n\n");
                frames.push(Frame {
                    wire,
                    terminal: None,
                    delta,
                    closing: state.reasons.iter().any(Option::is_some),
                });
            }
            Ok(())
        });
        (frames, result)
    }

    pub fn finish(&self) -> Result<(), &'static str> {
        self.decoder.finish()?;
        if !self.state.done {
            return Err("The signed Chat stream ended without a terminal receipt.");
        }
        Ok(())
    }
}

pub(super) fn json_reply(body: Value, count: usize) -> Result<JsonReply, &'static str> {
    let mut state = Choices::new(count);
    let text = state.accept(&body, false)?.unwrap_or_default();
    let receipt = state.complete(Some(body.clone()))?;
    Ok(JsonReply {
        body,
        receipt,
        text,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(value: Value) -> String {
        format!("data: {value}\n\n")
    }

    #[test]
    fn preserves_every_choice_and_primary_accounting_across_chunks() {
        let mut decoder = ChatSse::new(2);
        let body = event(json!({"id":"a", "choices":[
            {"index":1,"delta":{"content":"Alternative"},"finish_reason":"stop"},
            {"index":0,"delta":{"content":"Primary"},"finish_reason":"length"}]}))
            + &event(
                json!({"id":"a","choices":[],"usage":{"prompt_tokens":12,"completion_tokens":3}}),
            )
            + "data: [DONE]\n\n";
        let mut frames = Vec::new();
        for bytes in body.as_bytes().chunks(17) {
            let (new, result) = decoder.push(bytes);
            result.unwrap();
            frames.extend(new);
        }
        assert_eq!(frames.len(), 3);
        assert_eq!(frames[0].delta.as_deref(), Some("Primary"));
        assert!(String::from_utf8_lossy(&frames[0].wire).contains("Alternative"));
        let receipt = frames[2].terminal.take().unwrap();
        assert_eq!(receipt.finish_reason, "length");
        assert_eq!(receipt.usage.unwrap()["prompt_tokens"], 12);
        assert!(decoder.finish().is_ok());
        assert!(decoder.push(b"data: [DONE]\n\n").1.is_err());
    }

    #[test]
    fn rejects_missing_or_duplicate_choices_and_runtime_overrides() {
        let mut decoder = ChatSse::new(2);
        let incomplete = event(json!({"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}));
        assert!(decoder.push(incomplete.as_bytes()).1.is_ok());
        assert!(decoder.finish().is_err());
        assert!(decoder.push(b"data: [DONE]\n\n").1.is_err());
        assert!(
            json_reply(
                json!({"choices":[
            {"index":0,"message":{"content":"one"},"finish_reason":"stop"},
            {"index":0,"message":{"content":"two"},"finish_reason":"stop"}]}),
                2
            )
            .is_err()
        );
        assert!(matches!(
            Input::parse(
                json!({"model":"signed-model", "messages":[{"role":"user","content":"text"}],
            "galaris_llm_id":1234})
            ),
            Err(InputFault::Unsupported)
        ));
    }
}
