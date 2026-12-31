use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt};
use uuid::Uuid;

use crate::app::{
    inference::contracts::{
        AIMessage, Completion, InferenceError, InferenceRequest, Usage, UsageQuality,
    },
    inference::embedded_anthropic::ClaudeInputImage,
};

pub(super) fn user_prompt(
    request: &InferenceRequest,
    image: Option<&ClaudeInputImage>,
) -> Result<Value, InferenceError> {
    let content = if request.history.is_empty() {
        request.prompt.clone()
    } else {
        let history = serde_json::to_string(&request.history).map_err(|_| {
            InferenceError::InvalidRequest("Claude Agent could not encode the supplied history.")
        })?;
        format!(
            "Previous conversation messages, oldest first (JSON):\n{history}\n\nCurrent user message:\n{}",
            request.prompt
        )
    };
    let content = match image {
        Some(image) => json!([{"type":"text","text":content}, image.content_block()]),
        None => Value::String(content),
    };
    Ok(json!({
        "type": "user",
        "message": {"role": "user", "content": content},
        "parent_tool_use_id": null,
        "session_id": "default",
        "client_composed": true,
    }))
}

pub(super) async fn send_frame(
    output: &mut (impl AsyncWrite + Unpin),
    frame: &Value,
) -> Result<(), InferenceError> {
    let mut bytes = serde_json::to_vec(frame)
        .map_err(|_| InferenceError::Protocol("Claude Agent input could not be encoded."))?;
    bytes.push(b'\n');
    let blocked = |_| InferenceError::Protocol("Claude Agent input closed before admission.");
    output.write_all(&bytes).await.map_err(blocked)?;
    output.flush().await.map_err(blocked)
}

pub(super) struct FrameReader<R> {
    reader: R,
    pending: Vec<u8>,
}

impl<R: AsyncBufRead + Unpin> FrameReader<R> {
    pub(super) fn new(reader: R) -> Self {
        Self {
            reader,
            pending: Vec::new(),
        }
    }

    pub(super) async fn read(&mut self) -> Result<Option<Value>, InferenceError> {
        loop {
            let available = self.reader.fill_buf().await.map_err(|_| {
                InferenceError::Protocol("Claude Agent output closed while reading a frame.")
            })?;
            if available.is_empty() {
                return parse_frame(&std::mem::take(&mut self.pending));
            }
            let newline = available.iter().position(|&byte| byte == b'\n');
            let count = newline.map_or(available.len(), |index| index + 1);
            self.pending.try_reserve(count).map_err(|_| {
                InferenceError::Unavailable("Insufficient memory for the Claude Agent frame.")
            })?;
            self.pending.extend_from_slice(&available[..count]);
            self.reader.consume(count);
            if newline.is_some()
                && let Some(frame) = parse_frame(&std::mem::take(&mut self.pending))?
            {
                return Ok(Some(frame));
            }
        }
    }

    pub(super) async fn drain(&mut self) {
        let _ = tokio::io::copy(&mut self.reader, &mut tokio::io::sink()).await;
    }
}

fn parse_frame(bytes: &[u8]) -> Result<Option<Value>, InferenceError> {
    // The pinned CLI can print startup diagnostics outside the JSON protocol.
    // Never log an unparsed frame.
    if bytes.iter().find(|byte| !byte.is_ascii_whitespace()) != Some(&b'{') {
        return Ok(None);
    }
    serde_json::from_slice(bytes)
        .map(Some)
        .map_err(|_| InferenceError::Protocol("Claude Agent returned invalid stream JSON."))
}

use super::tools::Allowed;

pub(super) fn requests_unadmitted_tools(
    frame: &Value,
    allowed_tools: &Allowed,
    guarded: bool,
) -> bool {
    frame["message"]["content"]
        .as_array()
        .is_some_and(|blocks| {
            blocks
                .iter()
                .any(|block| unadmitted_tool(block, allowed_tools, guarded))
        })
}

fn unadmitted_tool(block: &Value, allowed_tools: &Allowed, guarded: bool) -> bool {
    match block["type"].as_str() {
        Some("server_tool_use") => true,
        // A guarded local proposal still has to pass PreToolUse and the
        // exact MCP correlation. Denial there must not abort the conversation.
        Some("tool_use") => block["name"].as_str().is_none_or(|name| {
            !allowed_tools.contains(name)
                && !(guarded && block["id"].as_str().is_some_and(|id| !id.is_empty()))
        }),
        _ => false,
    }
}

pub(super) struct ClaudeTrace {
    run_id: Uuid,
    message_number: u64,
    thinking: BTreeMap<(u64, u64), String>,
    stream_thinking: bool,
    stop_reason: Option<String>,
    allowed_tools: Allowed,
    guarded: bool,
    tool_blocks: BTreeSet<u64>,
}

impl ClaudeTrace {
    pub(super) fn new(
        run_id: Uuid,
        allowed_tools: Allowed,
        stream_thinking: bool,
        guarded: bool,
    ) -> Self {
        Self {
            run_id,
            message_number: 0,
            thinking: BTreeMap::new(),
            stream_thinking,
            stop_reason: None,
            allowed_tools,
            guarded,
            tool_blocks: BTreeSet::new(),
        }
    }

    pub(super) fn partial(&mut self, frame: &Value) -> Result<Option<AIMessage>, InferenceError> {
        let event = &frame["event"];
        match event["type"].as_str() {
            Some("message_start") => {
                self.message_number = self.message_number.saturating_add(1);
                self.stop_reason = None;
                self.tool_blocks.clear();
            }
            Some("message_delta") => {
                self.stop_reason = reason(&event["delta"]["stop_reason"]);
            }
            Some("content_block_start")
                if unadmitted_tool(&event["content_block"], &self.allowed_tools, self.guarded) =>
            {
                return Err(InferenceError::Protocol(
                    "Claude Agent attempted an unadmitted tool call.",
                ));
            }
            Some("content_block_start") if event["content_block"]["type"] == "tool_use" => {
                let index = event["index"]
                    .as_u64()
                    .ok_or(InferenceError::Protocol("Invalid Claude tool block index."))?;
                self.tool_blocks.insert(index);
            }
            Some("content_block_delta" | "content_block_stop") => {
                if let Some(index) = event["index"].as_u64() {
                    return self.block(event, index);
                }
            }
            _ => {}
        }
        Ok(None)
    }

    fn block(&mut self, event: &Value, index: u64) -> Result<Option<AIMessage>, InferenceError> {
        let key = (self.message_number, index);
        if event["type"] == "content_block_stop" {
            self.tool_blocks.remove(&index);
            return Ok(self.thinking.remove(&key).and_then(|block| {
                thinking(self.run_id, key, block, self.stream_thinking)
            }));
        }
        let delta = &event["delta"];
        match delta["type"].as_str() {
            Some("text_delta") => Ok(delta["text"]
                .as_str()
                .filter(|text| !text.is_empty())
                .map(|text| AIMessage::text(text.to_owned(), stream_id(self.run_id, key)))),
            Some("thinking_delta") => {
                if let Some(value) = delta["thinking"].as_str().filter(|value| !value.is_empty()) {
                    let block = self.thinking.entry(key).or_default();
                    if self.stream_thinking {
                        // Only the open block marker is needed for streamed deltas.
                        let mut message = AIMessage::thinking(value.into(), stream_id(self.run_id, key));
                        message.stream_complete = Some(false);
                        return Ok(Some(message));
                    }
                    block.try_reserve(value.len()).map_err(|_| {
                        InferenceError::Unavailable(
                            "Insufficient memory for the Claude Agent block.",
                        )
                    })?;
                    block.push_str(value);
                }
                Ok(None)
            }
            Some("input_json_delta") if self.tool_blocks.contains(&index) => Ok(None),
            Some("input_json_delta") => Err(InferenceError::Protocol(
                "Claude Agent attempted an unadmitted tool call.",
            )),
            _ => Ok(None),
        }
    }

    pub(super) fn finish(self) -> impl Iterator<Item = AIMessage> {
        let run_id = self.run_id;
        let streamed = self.stream_thinking;
        self.thinking
            .into_iter()
            .filter_map(move |(key, block)| thinking(run_id, key, block, streamed))
    }

    pub(super) fn terminal(&self, frame: &Value) -> Result<Completion, InferenceError> {
        let terminal_reason = frame["terminal_reason"].as_str();
        let stop_reason = reason(&frame["stop_reason"])
            .or_else(|| self.stop_reason.clone())
            .or_else(|| (terminal_reason == Some("max_turns")).then(|| "max_turns".into()));
        if frame["subtype"] == "error_max_turns" {
            return Err(InferenceError::Provider(
                "Claude Agent reached its output limit.",
            ));
        }
        if matches!(terminal_reason, Some("aborted_tools" | "aborted_streaming")) {
            return Err(InferenceError::Cancelled);
        }
        // A stop reason describes the model step. The SDK's terminal status
        // and returned text determine whether a reply can be published.
        match frame["is_error"].as_bool() {
            Some(false) if frame["subtype"] == "success" => {}
            Some(true) => {
                return Err(match frame["api_error_status"].as_u64() {
                    Some(400) => InferenceError::Provider("Claude Agent request rejected (HTTP 400)."),
                    Some(401) => InferenceError::Provider("Claude Agent authentication failed (HTTP 401)."),
                    Some(403) => InferenceError::Provider("Claude Agent access forbidden (HTTP 403)."),
                    Some(404) => InferenceError::Provider("Claude Agent endpoint or model not found (HTTP 404)."),
                    Some(413) => InferenceError::Provider("Claude Agent request too large (HTTP 413)."),
                    Some(429) => InferenceError::Unavailable("Claude Agent rate limit (HTTP 429)."),
                    Some(500) => InferenceError::Unavailable("Claude Agent provider error (HTTP 500)."),
                    Some(502) => InferenceError::Unavailable("Claude Agent gateway error (HTTP 502)."),
                    Some(503) => InferenceError::Unavailable("Claude Agent unavailable (HTTP 503)."),
                    Some(504) => InferenceError::Unavailable("Claude Agent gateway timeout (HTTP 504)."),
                    Some(529) => InferenceError::Unavailable("Claude Agent overloaded (HTTP 529)."),
                    _ if frame["subtype"] == "error_during_execution" =>
                        InferenceError::Provider("Claude Agent failed during execution."),
                    _ if frame["subtype"] == "error_max_budget_usd" =>
                        InferenceError::Provider("Claude Agent reported an exhausted budget."),
                    _ => InferenceError::Provider("Claude Agent reported a failed turn."),
                });
            }
            _ => {
                return Err(InferenceError::Protocol(
                    "Claude Agent returned an invalid terminal result.",
                ));
            }
        }
        let text = frame["result"]
            .as_str()
            .filter(|result| !result.trim().is_empty())
            .ok_or(InferenceError::Protocol(
                "Claude Agent returned an empty answer.",
            ))?;
        let usage = &frame["usage"];
        let uncached = counter(usage, "input_tokens");
        let cache_read = counter(usage, "cache_read_input_tokens");
        let cache_write = counter(usage, "cache_creation_input_tokens");
        let token_quality = match (
            usage["input_tokens"].as_u64(),
            usage["output_tokens"].as_u64(),
        ) {
            (Some(_), Some(_)) => UsageQuality::Exact,
            (Some(_), None) | (None, Some(_)) => UsageQuality::Partial,
            (None, None) => UsageQuality::Unknown,
        };
        Ok(Completion {
            text: text.to_owned(),
            structured_output: None,
            output_retry_assistant: None,
            usage: Usage {
                input_tokens: uncached
                    .saturating_add(cache_read)
                    .saturating_add(cache_write),
                output_tokens: counter(usage, "output_tokens"),
                cache_read_tokens: cache_read,
                cache_write_tokens: cache_write,
                reasoning_tokens: counter(usage, "reasoning_tokens"),
                requests: frame["num_turns"].as_u64().unwrap_or(1),
                token_quality,
                ..Usage::default()
            },
            finish_reason: stop_reason,
        })
    }
}

fn counter(usage: &Value, field: &str) -> u64 {
    usage[field].as_u64().unwrap_or_default()
}

fn reason(value: &Value) -> Option<String> {
    match value.as_str()? {
        known @ ("end_turn" | "max_tokens" | "stop_sequence" | "tool_use" | "pause_turn"
        | "refusal") => Some(known.into()),
        _ => None,
    }
}

fn stream_id(run_id: Uuid, (message_number, index): (u64, u64)) -> String {
    format!("claude:{run_id}:{message_number}:{index}")
}

fn thinking(run_id: Uuid, key: (u64, u64), block: String, streamed: bool) -> Option<AIMessage> {
    // Close an already streamed block without replaying its contents.
    let text = if streamed { "" } else { block.trim() };
    if !streamed && text.is_empty() {
        return None;
    }
    let mut message = AIMessage::thinking(text.to_owned(), stream_id(run_id, key));
    message.stream_complete = Some(true);
    Some(message)
}
