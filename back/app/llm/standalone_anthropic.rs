//! Anthropic Messages receipts. Standalone Tasks are always tool-free.

use serde_json::{Value, json};
use std::collections::BTreeSet;

use crate::{
    responses::{GatewayFrame, GatewayFunction},
    sse::Decoder,
};

pub(super) const CATALOG: &str = "anthropic-api";
pub(super) const HOST: &str = "api.anthropic.com";
pub(super) const PATH: &str = "/messages";
pub(super) const VERSION: &str = "2023-06-01";
const MODEL: &str = "claude-sonnet-4-6";
const MAX_TOKENS: u32 = 4096;
const MAX_COUNT: u64 = i32::MAX as u64;
const MAX_TOOL_JSON: usize = 64 * 1024;
const MAX_TOOL_TURN_BLOCKS: u64 = 64;
const MAX_GATEWAY_TEXT: usize = 256 * 1024;

#[derive(Clone)]
pub(super) struct SerialClientTool {
    pub(super) names: BTreeSet<String>,
    /// Constrains the current response, not the already supplied history.
    pub(super) forced: Option<String>,
    pub(super) history_ids: BTreeSet<String>,
}

impl SerialClientTool {
    fn issued<'a>(&self, block: &'a Value) -> Result<(&'a str, &'a str), &'static str> {
        let id = GatewayFunction::identifier(&block["id"])
            .ok_or("invalid Anthropic tool use identifier")?;
        let name = GatewayFunction::name(&block["name"])
            .filter(|name| {
                self.names.contains(*name)
                    && self.forced.as_deref().is_none_or(|forced| forced == *name)
            })
            .ok_or("invalid Anthropic caller tool selection")?;
        if self.history_ids.contains(id)
            || !bounded_tool_object(&block["input"])
            || !block.as_object().is_some_and(|object| object.len() == 4)
        {
            return Err("invalid Anthropic caller tool");
        }
        Ok((id, name))
    }
}

fn requested_tool(id: &str, name: &str, arguments: &Value) -> Value {
    json!({"id":id,"name":name,"type":"function","arguments":arguments,"status":"requested"})
}

fn terminal_reason(
    reason: &str,
    requested_tool: bool,
    serial: Option<&SerialClientTool>,
    allow_limit: bool,
) -> Option<&'static str> {
    match (reason, requested_tool) {
        ("end_turn", false) if serial.is_none_or(|tool| tool.forced.is_none()) => Some("end_turn"),
        ("tool_use", true) => Some("tool_use"),
        // A genuine truncation isn't a successful tool issue. Preserve it as
        // max_tokens without recording a caller action.
        ("max_tokens", false) if allow_limit => Some("max_tokens"),
        _ => None,
    }
}

fn safe_json(value: &Value) -> bool {
    match value {
        Value::String(value) => !value.contains('\0'),
        Value::Array(values) => values.iter().all(safe_json),
        Value::Object(fields) => fields
            .iter()
            .all(|(key, value)| !key.contains('\0') && safe_json(value)),
        Value::Number(number) => {
            // JSONB must represent the exact value without unbounded numeric
            // scale. The wire is otherwise opaque; no schema is evaluated.
            let raw = number.to_string();
            raw.len() <= 128
                && raw.split_once(['e', 'E']).is_none_or(|(_, exponent)| {
                    exponent
                        .parse::<i32>()
                        .is_ok_and(|value| (-512..=512).contains(&value))
                })
        }
        _ => true,
    }
}

pub(super) fn bounded_tool_object(value: &Value) -> bool {
    value.is_object() && value.to_string().len() <= MAX_TOOL_JSON && safe_json(value)
}

pub(super) fn qualified(model: &str, effort: Option<&str>) -> bool {
    model == MODEL && effort == Some("none")
}

pub(super) fn body(model: String, prompt: String, instructions: String) -> Value {
    json!({
        "model": model, "messages": [{"role": "user", "content": prompt}], "system": instructions,
        "stream": true, "max_tokens": MAX_TOKENS, "thinking": {"type": "disabled"},
    })
}

#[derive(Clone, Copy)]
enum Phase {
    Start,
    BetweenBlocks(u64),
    TextBlock(u64),
    ToolBlock(u64),
    Tail,
    Terminal,
    Stopped,
}

#[derive(Default)]
struct Usage {
    uncached: u64,
    cached: u64,
    written: u64,
    output: u64,
}

const INVALID_USAGE: &str = "invalid Anthropic usage evidence";

fn count(value: &Value) -> Result<u64, &'static str> {
    value
        .as_u64()
        .filter(|n| *n <= MAX_COUNT)
        .ok_or(INVALID_USAGE)
}

fn optional_count(value: &Value) -> Result<Option<u64>, &'static str> {
    (!value.is_null()).then(|| count(value)).transpose()
}

impl Usage {
    fn initial(raw: &Value) -> Result<Self, &'static str> {
        Ok(Self {
            uncached: count(&raw["input_tokens"])?,
            cached: optional_count(&raw["cache_read_input_tokens"])?.unwrap_or_default(),
            written: optional_count(&raw["cache_creation_input_tokens"])?.unwrap_or_default(),
            output: count(&raw["output_tokens"])?,
        })
    }

    fn cumulative(&mut self, raw: &Value) -> Result<(), &'static str> {
        // The text-only, single-model stream cannot change its input at runtime.
        for (key, initial) in [
            ("input_tokens", self.uncached),
            ("cache_read_input_tokens", self.cached),
            ("cache_creation_input_tokens", self.written),
        ] {
            if optional_count(&raw[key])?.is_some_and(|count| count != initial) {
                return Err(INVALID_USAGE);
            }
        }
        let output = count(&raw["output_tokens"])?;
        if output < self.output {
            return Err(INVALID_USAGE);
        }
        self.output = output;
        Ok(())
    }

    fn normalized(&self) -> Result<Value, &'static str> {
        // Messages excludes both cache counters from input_tokens. The native
        // ledger includes them exactly once in total input and tracks them separately.
        let input = self.uncached + self.cached + self.written;
        let total = input + self.output;
        if total > MAX_COUNT {
            return Err(INVALID_USAGE);
        }
        Ok(json!({
            "input_tokens": input, "output_tokens": self.output, "total_tokens": total,
            "input_tokens_details": {"cached_tokens": self.cached, "cache_write_tokens": self.written},
        }))
    }
}

struct PendingTool {
    id: String,
    name: String,
    initial: Value,
    partial: String,
}

struct MessageStream {
    phase: Phase,
    id: String,
    text: String,
    usage: Usage,
    stop_reason: &'static str,
    serial: Option<SerialClientTool>,
    pending: Option<PendingTool>,
    requested_tool: Option<Value>,
    content: Vec<Value>,
    text_start: usize,
}

impl Default for MessageStream {
    fn default() -> Self {
        Self {
            phase: Phase::Start,
            id: String::new(),
            text: String::new(),
            usage: Usage::default(),
            stop_reason: "end_turn",
            serial: None,
            pending: None,
            requested_tool: None,
            content: Vec::new(),
            text_start: 0,
        }
    }
}

impl MessageStream {
    fn accept<'a>(
        &mut self,
        payload: &'a Value,
        event: &[u8],
        allow_limit: bool,
    ) -> Result<Option<&'a str>, &'static str> {
        if matches!(self.phase, Phase::Stopped) {
            return Err("data followed Anthropic message_stop");
        }
        let mut delta = None;
        let kind = payload["type"]
            .as_str()
            .ok_or("missing Anthropic event type")?;
        if kind.as_bytes() != event {
            return Err("Anthropic event type disagrees with its SSE name");
        }
        self.phase = match (kind, self.phase) {
            ("ping", _) => return Ok(None),
            ("error", _) => return Err("Anthropic reported a stream error"),
            ("message_start", Phase::Start) => {
                let message = &payload["message"];
                if message["type"] != "message"
                    || message["role"] != "assistant"
                    || message["model"] != MODEL
                    || !message["stop_reason"].is_null()
                    || !message["stop_sequence"].is_null()
                    || !message["content"].as_array().is_some_and(Vec::is_empty)
                {
                    return Err("Anthropic message differs from the admitted text-only profile");
                }
                self.id = message["id"]
                    .as_str()
                    .filter(|id| !id.is_empty())
                    .ok_or("Anthropic stream omitted its request identifier")?
                    .to_owned();
                self.usage = Usage::initial(&message["usage"])?;
                Phase::BetweenBlocks(0)
            }
            ("content_block_start", Phase::BetweenBlocks(index))
                if payload["index"].as_u64() == Some(index) =>
            {
                let content = &payload["content_block"];
                if self.serial.is_some() && index >= MAX_TOOL_TURN_BLOCKS {
                    return Err("Anthropic exceeded the caller tool turn block bound");
                }
                match content["type"].as_str() {
                    Some("text") => {
                        self.text_start = self.text.len();
                        delta = Some(
                            content["text"]
                                .as_str()
                                .ok_or("invalid Anthropic text block")?,
                        );
                        Phase::TextBlock(index)
                    }
                    Some("tool_use") => {
                        let tool = self
                            .serial
                            .as_ref()
                            .ok_or("Anthropic returned an undeclared tool use")?;
                        if self.requested_tool.is_some() {
                            return Err("invalid Anthropic caller tool start");
                        }
                        let (id, name) = tool.issued(content)?;
                        self.pending = Some(PendingTool {
                            id: id.into(),
                            name: name.into(),
                            initial: content["input"].clone(),
                            partial: String::new(),
                        });
                        Phase::ToolBlock(index)
                    }
                    _ => return Err("Anthropic returned an unsupported content block"),
                }
            }
            ("content_block_delta", Phase::TextBlock(index))
                if payload["index"].as_u64() == Some(index) =>
            {
                let part = &payload["delta"];
                if part["type"] != "text_delta" {
                    return Err("Anthropic returned a non-text delta");
                }
                delta = Some(
                    part["text"]
                        .as_str()
                        .ok_or("invalid Anthropic text delta")?,
                );
                Phase::TextBlock(index)
            }
            ("content_block_stop", Phase::TextBlock(index))
                if payload["index"].as_u64() == Some(index) =>
            {
                if self.serial.is_some() {
                    self.content
                        .push(json!({"type":"text","text":&self.text[self.text_start..]}));
                }
                Phase::BetweenBlocks(index + 1)
            }
            ("content_block_delta", Phase::ToolBlock(index))
                if payload["index"].as_u64() == Some(index) =>
            {
                let part = &payload["delta"];
                let pending = self
                    .pending
                    .as_mut()
                    .ok_or("Anthropic caller tool start is missing")?;
                let fragment = part["partial_json"]
                    .as_str()
                    .ok_or("invalid Anthropic tool argument fragment")?;
                if part["type"] != "input_json_delta"
                    || !part.as_object().is_some_and(|object| object.len() == 2)
                    || !pending
                        .initial
                        .as_object()
                        .is_some_and(serde_json::Map::is_empty)
                    || pending.partial.len().saturating_add(fragment.len()) > MAX_TOOL_JSON
                    || fragment.contains('\0')
                {
                    return Err("invalid Anthropic tool argument fragment");
                }
                pending.partial.push_str(fragment);
                Phase::ToolBlock(index)
            }
            ("content_block_stop", Phase::ToolBlock(index))
                if payload["index"].as_u64() == Some(index) =>
            {
                let pending = self
                    .pending
                    .take()
                    .ok_or("Anthropic caller tool start is missing")?;
                let arguments: Value = if pending.partial.is_empty() {
                    pending.initial
                } else {
                    serde_json::from_str(&pending.partial)
                        .map_err(|_| "incomplete Anthropic tool arguments")?
                };
                if !bounded_tool_object(&arguments) {
                    return Err("invalid Anthropic caller tool arguments");
                }
                self.requested_tool = Some(requested_tool(&pending.id, &pending.name, &arguments));
                let block = json!({"type":"tool_use","id":pending.id,"name":pending.name,"input":arguments});
                self.content.push(block);
                Phase::BetweenBlocks(index + 1)
            }
            ("message_delta", Phase::BetweenBlocks(1..) | Phase::Tail) => {
                self.usage.cumulative(&payload["usage"])?;
                if !payload["delta"].is_object() || !payload["delta"]["stop_sequence"].is_null() {
                    return Err("invalid Anthropic terminal evidence");
                }
                match &payload["delta"]["stop_reason"] {
                    Value::Null => Phase::Tail,
                    Value::String(reason) => {
                        self.stop_reason = terminal_reason(
                            reason,
                            self.requested_tool.is_some(),
                            self.serial.as_ref(),
                            allow_limit,
                        )
                        .ok_or("Anthropic terminal reason disagrees with its output")?;
                        Phase::Terminal
                    }
                    _ => return Err("Anthropic terminal reason disagrees with its output"),
                }
            }
            ("message_stop", Phase::Terminal) => Phase::Stopped,
            _ => return Err("Anthropic returned an unsupported event or event order"),
        };
        if let Some(text) = delta {
            self.text.push_str(text);
        }
        Ok(delta)
    }

    fn has_receipt(&self) -> bool {
        matches!(self.phase, Phase::Stopped)
            && (self.requested_tool.is_some() || !self.text.trim().is_empty())
    }
}

/// A successful Task receipt requires complete text blocks, cumulative output
/// usage, an end-turn reason and message_stop. Its exact cohort is unchanged.
pub(super) fn receipt(stream: &[u8]) -> Result<(String, Value), &'static str> {
    let mut decoder = Decoder::default();
    let mut state = MessageStream::default();
    decoder.push(stream, |data, event| {
        let payload: Value =
            serde_json::from_slice(data).map_err(|_| "invalid Anthropic stream event")?;
        state.accept(&payload, event, false)?;
        Ok(())
    })?;
    decoder.finish()?;
    if !state.has_receipt() {
        return Err("Anthropic omitted a complete text receipt");
    }
    let usage = state.usage.normalized()?;
    Ok((state.text, json!({"id": state.id, "usage": usage})))
}

pub(super) struct GatewayMessagesSse {
    state: MessageStream,
    decoder: Decoder,
    public_model: String,
}

/// Decode one complete Messages reply. HTTP framing has already bounded the
/// body and reached EOF without a transport error. Nothing here opens a stream
/// or runs the caller's tool. The return is public JSON, text and private receipt.
pub(super) fn gateway_json(
    bytes: &[u8],
    public_model: &str,
    serial: Option<&SerialClientTool>,
) -> Result<(Value, String, Value), &'static str> {
    let mut body: Value = serde_json::from_slice(bytes)
        .map_err(|_| "The Anthropic Messages provider returned incomplete or invalid JSON.")?;
    let invalid = "The Anthropic Messages provider returned invalid completion evidence.";
    if body["type"] != "message"
        || body["role"] != "assistant"
        || body["model"] != MODEL
        || body.get("stop_sequence") != Some(&Value::Null)
        || !body["container"].is_null()
        || !body["error"].is_null()
        || !safe_json(&body)
    {
        return Err(invalid);
    }
    let id = body["id"]
        .as_str()
        .filter(|value| !value.trim().is_empty() && value.len() <= 300)
        .ok_or(invalid)?;
    let stop = body["stop_reason"].as_str().ok_or(invalid)?;
    let blocks = body["content"]
        .as_array()
        .filter(|blocks| !blocks.is_empty() && blocks.len() as u64 <= MAX_TOOL_TURN_BLOCKS)
        .ok_or(invalid)?;
    let mut output = String::new();
    let mut requested = None;
    for block in blocks {
        match block["type"].as_str() {
            Some("text") => {
                let text = block["text"].as_str().ok_or(invalid)?;
                // Citations are not enabled in this profile. A provider may
                // include its empty optional field, but never citation data.
                if !block.as_object().is_some_and(|fields| {
                    fields
                        .keys()
                        .all(|key| matches!(key.as_str(), "type" | "text" | "citations"))
                }) || !(block["citations"].is_null()
                    || block["citations"].as_array().is_some_and(Vec::is_empty))
                    || output.len().saturating_add(text.len()) > MAX_GATEWAY_TEXT
                {
                    return Err(invalid);
                }
                output.push_str(text);
            }
            Some("tool_use") if requested.is_none() => {
                let tool = serial.ok_or(invalid)?;
                let (id, name) = tool.issued(block)?;
                requested = Some(requested_tool(id, name, &block["input"]));
            }
            _ => return Err(invalid),
        }
    }
    let stop = terminal_reason(stop, requested.is_some(), serial, true).ok_or(invalid)?;
    if requested.is_none() && output.trim().is_empty() {
        return Err(invalid);
    }
    let mut receipt = json!({
        "id":id, "status":stop, "usage":Usage::initial(&body["usage"])?.normalized()?,
        "provider_receipt":body,
    });
    if let Some(requested) = requested {
        receipt["caller_tool"] = requested;
    }
    body["model"] = json!(public_model);
    if let Some(blocks) = body["content"].as_array_mut() {
        for block in blocks {
            if block["type"] == "text"
                && let Some(fields) = block.as_object_mut()
            {
                // Match the historical JSON text block. It can be echoed as
                // client history even when the provider supplied citations:null.
                fields.remove("citations");
            }
        }
    }
    Ok((body, output, receipt))
}

impl GatewayMessagesSse {
    pub(super) fn new(public_model: &str, tool: Option<&SerialClientTool>) -> Self {
        Self {
            state: MessageStream {
                serial: tool.cloned(),
                ..MessageStream::default()
            },
            decoder: Decoder::default(),
            public_model: public_model.to_owned(),
        }
    }

    pub(super) fn push(&mut self, bytes: &[u8]) -> (Vec<GatewayFrame>, Result<(), &'static str>) {
        let mut frames = Vec::new();
        let decoded = self.decoder.push(bytes, |data, event| {
            let mut payload: Value = serde_json::from_slice(data).map_err(|_| "invalid Anthropic stream event")?;
            let delta = self.state.accept(&payload, event, true)?.filter(|part| !part.is_empty()).map(str::to_owned);
            if self.state.text.len() > MAX_GATEWAY_TEXT {
                return Err("Anthropic text exceeded the gateway receipt bound");
            }
            if event == b"message_start" {
                // Public clients see the selector they requested, not the
                // provider identity. Validate the real model before replacing it.
                payload["message"]["model"] = json!(self.public_model);
            }
            let terminal = if event == b"message_stop" {
                if !self.state.has_receipt() {
                    return Err("Anthropic omitted a complete Messages receipt");
                }
                let state = &self.state;
                let mut receipt = json!({"id":state.id,"status":state.stop_reason,"usage":state.usage.normalized()?,
                    "provider_receipt":{"id":state.id,"type":"message","model":MODEL, "stop_reason":state.stop_reason,
                        "usage":{"input_tokens":state.usage.uncached,"output_tokens":state.usage.output,
                            "cache_read_input_tokens":state.usage.cached,"cache_creation_input_tokens":state.usage.written}}});
                if state.serial.is_some() {
                    receipt["provider_receipt"]["content"] = json!(state.content);
                }
                if let Some(tool) = &state.requested_tool {
                    receipt["caller_tool"] = tool.clone();
                }
                Some((true, receipt))
            } else { None };
            let mut wire = b"event: ".to_vec();
            wire.extend_from_slice(event);
            wire.extend_from_slice(b"\ndata: ");
            wire.extend_from_slice(payload.to_string().as_bytes());
            wire.extend_from_slice(b"\n\n");
            frames.push(GatewayFrame { wire, delta, terminal });
            Ok(())
        });
        (frames, decoded)
    }
}
