//! Assembly and validation of streamed Responses provider frames.

use std::collections::{BTreeMap, BTreeSet};

use std::io::{BufRead, Write};

use galaris_runtime_protocol::{MAX_FRAME_BYTES, receive, send};

use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::sse::{Decoder, decode_frame};

#[derive(Default)]
struct Response {
    items: Vec<Value>,
    done_items: BTreeMap<u64, Value>,
    pending: BTreeMap<u64, Value>,
    private_outputs: BTreeSet<u64>,
    text: String,
    completed: bool,
}

#[derive(Clone, Copy)]
struct Collection {
    tool_limit: usize,
    text: bool,
    reasoning_events: bool,
}

impl Collection {
    fn keeps(self, item: &Value) -> bool {
        matches!(item["type"].as_str(), Some("reasoning" | "function_call"))
            || (self.text && item["type"] == "message")
    }
}

impl Response {
    fn private_output(&self, event: &Value) -> bool {
        self.private_outputs.contains(&output_index(event))
    }

    fn event<'a>(
        &mut self,
        event: &'a Value,
        collection: Collection,
    ) -> Result<Option<&'a str>, &'static str> {
        if self.completed {
            return Err("data followed the completed conversation response");
        }
        match event["type"].as_str() {
            Some("response.output_item.added")
                if event["item"]["type"] == "message" && is_reasoning_phase(&event["item"]["phase"]) =>
            {
                self.private_outputs.insert(output_index(event));
            }
            Some("response.output_item.added") if event["item"]["type"] == "function_call" => {
                if self.pending.len() >= collection.tool_limit {
                    return Err("unexpected conversation tool call");
                }
                let index = event["output_index"]
                    .as_u64()
                    .ok_or("missing tool output index")?;
                let mut item = event["item"].clone();
                if item["arguments"].is_null() {
                    item["arguments"] = json!("");
                }
                if self.pending.insert(index, item).is_some() {
                    return Err("duplicate conversation output index");
                }
            }
            Some("response.function_call_arguments.delta") => {
                let index = event["output_index"]
                    .as_u64()
                    .ok_or("missing tool output index")?;
                let item = self
                    .pending
                    .get_mut(&index)
                    .ok_or("unexpected tool arguments")?;
                if event["item_id"] != item["id"] || self.done_items.contains_key(&index) {
                    return Err("tool arguments belong to a different output");
                }
                let Value::String(arguments) = &mut item["arguments"] else {
                    return Err("invalid tool arguments");
                };
                arguments.push_str(event["delta"].as_str().ok_or("invalid tool fragment")?);
            }
            Some("response.output_item.done") => {
                let item = &event["item"];
                if collection.tool_limit == 0 && item["type"] == "function_call" {
                    return Err("the final response requested another tool");
                }
                if collection.tool_limit > 0 && collection.keeps(item) {
                    let index = event["output_index"]
                        .as_u64()
                        .ok_or("missing output index")?;
                    if self.done_items.insert(index, item.clone()).is_some() {
                        return Err("duplicate completed response item");
                    }
                }
            }
            Some("response.output_text.delta") if collection.text => {
                let delta = event["delta"]
                    .as_str()
                    .ok_or("invalid response text fragment")?;
                if self.private_output(event) {
                    return Ok(None);
                }
                self.text.push_str(delta);
                return Ok(Some(delta));
            }
            Some("response.completed") => {
                if event["response"]["status"] != "completed" {
                    return Err("conversation response did not complete");
                }
                self.completed = true;
                let items = event["response"]["output"]
                    .as_array()
                    .ok_or("missing response output")?;
                if collection.tool_limit > 0 {
                    let outputs: BTreeMap<u64, Value> = if items.is_empty() {
                        std::mem::take(&mut self.done_items)
                    } else {
                        items
                            .iter()
                            .enumerate()
                            .filter(|(_, item)| collection.keeps(item))
                            .map(|(index, item)| (index as u64, item.clone()))
                            .collect()
                    };
                    let calls = outputs
                        .iter()
                        .filter(|(_, item)| item["type"] == "function_call");
                    if calls.count() != self.pending.len() {
                        return Err("streamed and completed read calls disagree");
                    }
                    for (index, streamed) in &self.pending {
                        let call = outputs.get(index).ok_or("missing completed read call")?;
                        if ["type", "id", "call_id", "name", "arguments"]
                            .iter()
                            .any(|key| call[key] != streamed[key])
                            || self.done_items.get(index).is_some_and(|done| done != call)
                        {
                            return Err("streamed and completed read calls disagree");
                        }
                    }
                    self.items = outputs.into_values().collect();
                } else if items.iter().any(|item| item["type"] == "function_call") {
                    return Err("the final response requested another tool");
                }
            }
            Some("response.failed" | "response.incomplete" | "error") => {
                return Err("the provider failed to complete the conversation response");
            }
            _ => {}
        }
        Ok(None)
    }
}

pub(crate) fn is_reasoning_phase(phase: &Value) -> bool {
    phase.as_str().is_some_and(|phase| {
        phase.eq_ignore_ascii_case("analysis") || phase.eq_ignore_ascii_case("commentary")
    })
}

/// A provider can stream internal commentary as a message rather than a reasoning item.
pub fn is_private_response_item(item: &Value) -> bool {
    item["type"] == "reasoning" || (item["type"] == "message" && is_reasoning_phase(&item["phase"]))
}

fn output_index(event: &Value) -> u64 {
    event["output_index"].as_u64().unwrap_or(0)
}

fn collect(
    input: &mut impl BufRead,
    mut emit: impl FnMut(Value) -> Result<(), &'static str>,
    collection: Collection,
) -> Result<Response, &'static str> {
    let mut response = Response::default();
    let mut size = 0;
    let mut decoder = Decoder::default();
    loop {
        let frame = receive(input)?;
        if frame["kind"] == "end" {
            break;
        }
        if frame.get("chunk").is_some() {
            let decoded = decode_chunk(&mut decoder, &frame, |event| {
                if let Some(delta) = response.event(&event, collection)? {
                    emit(json!({"kind":"delta","text":delta}))?;
                } else if collection.reasoning_events
                    && let Some(delta) = JournalDelta::from_event(&event, None, response.private_output(&event))
                {
                    emit(
                        json!({"kind":"delta","text":delta.content,"reasoning_id":delta.stream_id}),
                    )?;
                }
                Ok(())
            });
            if let Err(message) = decoded {
                emit(json!({"kind":"error","message":message}))?;
                return Err(message);
            }
            emit(json!({"kind":"continue"}))?;
            continue;
        }
        let raw = frame["data"].as_str().ok_or("missing SSE data frame")?;
        size += raw.len() as u64;
        if size > MAX_FRAME_BYTES {
            return Err("conversation stream exceeded its bound");
        }
        let event: Value =
            serde_json::from_str(raw).map_err(|_| "invalid native Responses event")?;
        match response.event(&event, collection)? {
            Some(delta) => emit(json!({"kind":"delta","text":delta}))?,
            None => emit(json!({"kind":"continue"}))?,
        }
    }
    decoder.finish()?;
    if !response.completed || (collection.tool_limit == 0 && response.text.trim().is_empty()) {
        return Err("the conversation stream ended without a complete result");
    }
    Ok(response)
}

fn decode_chunk(
    decoder: &mut Decoder,
    frame: &Value,
    mut emit: impl FnMut(Value) -> Result<(), &'static str>,
) -> Result<(), &'static str> {
    decode_frame(decoder, frame, |data| {
        if data == "[DONE]" {
            return Ok(());
        }
        let event: Value = serde_json::from_str(data).map_err(|_| "invalid Responses JSON")?;
        if !event["type"].is_string() {
            return Err("invalid Responses event");
        }
        emit(event)
    })
}

struct JournalDelta {
    stream_id: String,
    content: String,
    reasoning: bool,
}

impl JournalDelta {
    fn from_event(event: &Value, text: Option<&str>, private_output: bool) -> Option<Self> {
        let output = output_index(event);
        let (content, reasoning, part) = if let Some(text) = text {
            (text, false, "content_index")
        } else {
            let part = match event["type"].as_str()? {
                "response.reasoning_summary_text.delta" => "summary_index",
                "response.reasoning_text.delta" => "content_index",
                "response.output_text.delta" if private_output => "content_index",
                _ => return None,
            };
            (event["delta"].as_str()?, true, part)
        };
        let index = event[part].as_u64().unwrap_or(0);
        let kind = if reasoning { "thinking" } else { "text" };
        Some(Self {
            stream_id: format!("{kind}:{output}:{part}:{index}"),
            content: content.to_owned(),
            reasoning,
        })
    }

    fn write(self, output: &mut impl Write) -> Result<(), &'static str> {
        let (kind, tool) = if self.reasoning {
            ("tool", Some("thinking"))
        } else {
            ("text", None)
        };
        send(
            output,
            json!({
                "kind":"message",
                "message":{"type":kind, "tool_name":tool, "content":self.content, "stream_id":self.stream_id},
            }),
        )
    }
}

fn journal_tool(
    item: &Value,
    index: usize,
    output: &mut impl Write,
    complete: bool,
) -> Result<(), &'static str> {
    if complete && item["status"] != "completed" {
        return Err("the provider returned an unfinished tool call");
    }
    let call_id = item["call_id"].as_str().ok_or("missing tool call id")?;
    let name = item["name"].as_str().ok_or("missing tool name")?;
    let arguments = item["arguments"].as_str().ok_or("missing tool arguments")?;
    let parsed = serde_json::from_str::<Value>(arguments).ok();
    send(
        output,
        json!({
            "kind":"message",
            "message":{
                "type":"tool", "tool_name":name, "tool_call_external_id":call_id,
                "tool_arguments":parsed.filter(Value::is_object), "content":arguments,
                    "stream_id":format!("tool:{index}"), "stream_mode":"snapshot",
            },
        }),
    )
}

fn journal(
    input: &mut impl BufRead,
    output: &mut impl Write,
    progressive_tools: bool,
    include_response_items: bool,
) -> Result<(), &'static str> {
    let collection = Collection {
        tool_limit: 32,
        text: true,
        reasoning_events: false,
    };
    let mut decoder = Decoder::default();
    let mut response = Response::default();
    let mut recorded_tools = BTreeSet::new();
    loop {
        let frame = receive(input)?;
        if frame["kind"] == "end" {
            break;
        }
        let mut pending: Option<JournalDelta> = None;
        let decoded = decode_chunk(&mut decoder, &frame, |event| {
            let text = response.event(&event, collection)?;
            if let Some(delta) = JournalDelta::from_event(&event, text, response.private_output(&event)) {
                if let Some(previous) = &mut pending
                    && previous.stream_id == delta.stream_id
                {
                    previous.content.push_str(&delta.content);
                } else if let Some(previous) = pending.replace(delta) {
                    previous.write(output)?;
                }
            }
            if progressive_tools
                && matches!(
                    event["type"].as_str(),
                    Some("response.output_item.added" | "response.function_call_arguments.delta")
                )
                && let Some(index) = event["output_index"].as_u64()
                && let Some(item) = response.pending.get(&index)
            {
                if let Some(delta) = pending.take() {
                    delta.write(output)?;
                }
                journal_tool(item, index as usize, output, false)?;
            }
            let completed_tool = (event["type"] == "response.output_item.done"
                && event["item"]["type"] == "function_call")
                .then_some(&event["item"]);
            if completed_tool.is_some() || response.completed {
                if let Some(delta) = pending.take() {
                    delta.write(output)?;
                }
                for item in completed_tool.into_iter().chain(
                    response
                        .items
                        .iter()
                        .filter(|item| item["type"] == "function_call"),
                ) {
                    if recorded_tools
                        .insert(item["call_id"].as_str().unwrap_or_default().to_owned())
                    {
                        let index = if progressive_tools {
                            response
                                .pending
                                .iter()
                                .find(|(_, pending)| pending["call_id"] == item["call_id"])
                                .map(|(index, _)| *index as usize)
                                .unwrap_or(recorded_tools.len() - 1)
                        } else {
                            recorded_tools.len() - 1
                        };
                        journal_tool(item, index, output, true)?;
                    }
                }
            }
            Ok(())
        });
        if let Some(delta) = pending {
            delta.write(output)?;
        }
        decoded?;
        send(output, json!({"kind":"continue"}))?;
    }
    decoder.finish()?;
    if !response.completed {
        return Err("the provider stream ended without a complete response");
    }
    let calls: Vec<_> = response
        .items
        .iter()
        .filter(|item| item["type"] == "function_call")
        .map(|item| json!({"id":item["call_id"],"name":item["name"],"arguments":item["arguments"]}))
        .collect();
    let reasoning: Vec<_> = response
        .items
        .iter()
        .filter(|item| item["type"] == "reasoning")
        .collect();
    send(
        output,
        json!({"kind":"complete","reply":{"text": response.text, "calls":calls, "reasoning_items":reasoning,
            "response_items": if include_response_items { response.items.as_slice() } else { &[] }}}),
    )
}

pub fn run_journal(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), &'static str> {
    run_wire_journal(input, output, false)
}

pub fn run_wire_journal(
    input: &mut impl BufRead,
    output: &mut impl Write,
    progressive_tools: bool,
) -> Result<(), &'static str> {
    match journal(input, output, progressive_tools, false) {
        Ok(()) => Ok(()),
        Err(message) => send(output, json!({"kind":"error","message":message})),
    }
}

pub fn run_structured_journal(
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<(), &'static str> {
    match journal(input, output, true, true) {
        Ok(()) => Ok(()),
        Err(message) => send(output, json!({"kind":"error","message":message})),
    }
}

pub fn collect_items(
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<Vec<Value>, &'static str> {
    Ok(collect(
        input,
        |event| send(output, event),
        Collection {
            tool_limit: 2,
            text: false,
            reasoning_events: false,
        },
    )?
    .items)
}

pub fn collect_text(
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<String, &'static str> {
    Ok(collect(
        input,
        |event| send(output, event),
        Collection {
            tool_limit: 0,
            text: true,
            reasoning_events: false,
        },
    )?
    .text)
}

/// One private stateless response. Receipt and text are interpreted by the
/// same state machine used by the streaming text executor.
pub(crate) fn complete_tool_free_sse(stream: &[u8]) -> Result<(String, Value), &'static str> {
    let (progress, terminal) = decode_complete_tool_free_sse(stream)?;
    if progress.trim().is_empty() {
        return Err("provider omitted the completed text");
    }
    Ok((progress, terminal))
}

const GATEWAY_ARGUMENT_LIMIT: usize = 64 * 1024;

/// A checked caller-function item, never a gateway invocation.
pub(crate) struct GatewayFunction<'a> {
    pub(crate) item_id: &'a str,
    pub(crate) call_id: &'a str,
    pub(crate) name: &'a str,
    pub(crate) arguments: Value,
}

impl<'a> GatewayFunction<'a> {
    fn token(value: &Value, limit: usize) -> Option<&str> {
        value.as_str().filter(|value| !value.is_empty() && value.len() <= limit &&
            value.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-')))
    }

    pub(crate) fn identifier(value: &Value) -> Option<&str> { Self::token(value, 200) }

    pub(crate) fn name(value: &Value) -> Option<&str> { Self::token(value, 64) }

    pub(crate) fn completed(item: &'a Value, declared: &str) -> Option<Self> {
        if item["type"] != "function_call" || item["status"] != "completed" {
            return None;
        }
        let name = Self::name(&item["name"]).filter(|name| *name == declared)?;
        let raw = item["arguments"].as_str().filter(|raw| raw.len() <= GATEWAY_ARGUMENT_LIMIT)?;
        let arguments = serde_json::from_str::<Value>(raw).ok().filter(Value::is_object)?;
        Some(Self { item_id: Self::identifier(&item["id"])?, call_id: Self::identifier(&item["call_id"])?,
            name, arguments })
    }
}

fn validate_gateway_function(event: &Value, kind: &str, declared: Option<&str>, response: &Response)
    -> Result<(), &'static str> {
    let invalid = "invalid caller-function evidence in the Responses stream";
    let item = &event["item"];
    let permitted = |item: &Value| item["type"] == "message" && !is_private_response_item(item) ||
        declared.is_some_and(|name| item["type"] == "function_call" && item["name"] == name);
    if event.get("item").is_some_and(|item| !permitted(item)) ||
        event["response"]["output"].as_array().is_some_and(|items| items.iter().any(|item| !permitted(item)))
    {
        return Err("unsupported output in the Responses gateway");
    }
    match kind {
        "response.output_item.added" if item["type"] == "function_call" => {
            if GatewayFunction::identifier(&item["id"]).is_none() || GatewayFunction::identifier(&item["call_id"]).is_none()
                || !(item["arguments"].is_null() || item["arguments"] == "")
            {
                return Err(invalid);
            }
        }
        "response.function_call_arguments.delta" | "response.function_call_arguments.done" => {
            let index = event["output_index"].as_u64().ok_or(invalid)?;
            let pending = response.pending.get(&index).filter(|pending| pending["id"] == event["item_id"])
                .filter(|_| !response.done_items.contains_key(&index)).ok_or(invalid)?;
            let arguments = pending["arguments"].as_str().ok_or(invalid)?;
            if kind.ends_with(".delta") {
                let delta = event["delta"].as_str().ok_or(invalid)?;
                if arguments.len().saturating_add(delta.len()) > GATEWAY_ARGUMENT_LIMIT {
                    return Err(invalid);
                }
            } else if event["arguments"] != arguments ||
                !serde_json::from_str::<Value>(arguments).is_ok_and(|value| value.is_object())
            {
                return Err(invalid);
            }
        }
        "response.output_item.done" if item["type"] == "function_call" => {
            let index = event["output_index"].as_u64().ok_or(invalid)?;
            let pending = response.pending.get(&index).ok_or(invalid)?;
            if declared.and_then(|name| GatewayFunction::completed(item, name)).is_none() ||
                ["type", "id", "call_id", "name", "arguments"].iter().any(|key| item[key] != pending[key])
            {
                return Err(invalid);
            }
        }
        "response.completed" if !response.pending.is_empty() => {
            let Some(item) = event["response"]["output"].as_array().and_then(|items| items.last()) else {
                return Err(invalid);
            };
            if declared.and_then(|name| GatewayFunction::completed(item, name)).is_none() {
                return Err(invalid);
            }
        }
        _ => {}
    }
    Ok(())
}

/// Decode public Responses events incrementally before making them visible to the
/// external caller. The route publishes the terminal receipt only after commit.
#[derive(Default)]
pub struct GatewayTextSse {
    decoder: Decoder,
    response: Response,
    terminal: bool,
    tool: Option<String>,
}

pub struct GatewayFrame {
    pub wire: Vec<u8>,
    pub delta: Option<String>,
    pub terminal: Option<(bool, Value)>,
}

impl GatewayTextSse {
    pub fn with_serial_tool(tool: Option<&str>) -> Self {
        Self { tool: tool.map(str::to_owned), ..Self::default() }
    }

    pub fn push(&mut self, data: &[u8]) -> (Vec<GatewayFrame>, Result<(), &'static str>) {
        let mut frames = Vec::new();
        let decoded = self.decoder.push(data, |payload, name| {
            // Some Responses upstreams send a standalone marker after the
            // receipt. It is not a second completion or accounting event.
            if self.terminal && payload == b"[DONE]" {
                return Ok(());
            }
            if self.terminal {
                return Err("data followed the terminal Responses receipt");
            }
            let event: Value = serde_json::from_slice(payload).map_err(|_| "invalid Responses provider event")?;
            let kind = event["type"].as_str().ok_or("missing Responses event type")?;
            if !name.is_empty() && kind.as_bytes() != name {
                return Err("Responses event name disagrees with its evidence");
            }
            if !matches!(kind, "response.created" | "response.in_progress" | "response.output_item.added"
                | "response.output_item.done" | "response.content_part.added" | "response.content_part.done"
                | "response.output_text.delta" | "response.output_text.done" | "response.refusal.delta"
                | "response.refusal.done" | "response.completed" | "response.incomplete" | "response.failed" | "error"
                | "response.function_call_arguments.delta" | "response.function_call_arguments.done")
            {
                return Err("unsupported event in the Responses gateway");
            }
            validate_gateway_function(&event, kind, self.tool.as_deref(), &self.response)?;
            let fault = matches!(kind, "response.incomplete" | "response.failed" | "error");
            let delta = if fault { None } else {
                self.response.event(&event, Collection { tool_limit: if self.tool.is_some() { 1 } else { 0 }, text: true, reasoning_events: false })?
                    .map(str::to_owned)
            };
            let terminal = if self.response.completed || fault {
                self.terminal = true;
                Some((!fault, event["response"].clone()))
            } else { None };
            let mut wire = Vec::with_capacity(name.len() + payload.len() + 16);
            if !name.is_empty() {
                wire.extend_from_slice(b"event: ");
                wire.extend_from_slice(name);
                wire.push(b'\n');
            }
            for line in payload.split(|value| *value == b'\n') {
                wire.extend_from_slice(b"data: ");
                wire.extend_from_slice(line);
                wire.push(b'\n');
            }
            wire.push(b'\n');
            frames.push(GatewayFrame { wire, delta, terminal });
            Ok(())
        });
        (frames, decoded)
    }
}

/// Internal use of the same single-function evidence as the public wire
/// decoder, without publishing any deltas or accepting unsealed partial SSE.
pub(crate) fn complete_serial_tool_sse(stream: &[u8], tool: &str) -> Result<(String, Value), &'static str> {
    let mut decoder = GatewayTextSse::with_serial_tool(Some(tool));
    let (frames, result) = decoder.push(stream);
    result?;
    decoder.decoder.finish()?;
    let (ok, terminal) = frames.into_iter().find_map(|frame| frame.terminal)
        .ok_or("provider omitted a completed tool turn")?;
    let output = terminal["output"].as_array().ok_or("invalid completed tool turn")?;
    let called = output.last().is_some_and(|item| GatewayFunction::completed(item, tool).is_some());
    if !ok || if called { output.len() != 1 || !decoder.response.text.is_empty() }
        else { decoder.response.text.trim().is_empty() } {
        return Err("provider returned no usable completed tool turn");
    }
    Ok((decoder.response.text, terminal))
}

/// Collect a private structured result, not a public tool invocation. Return
/// the usage receipt even if its closed output contract cannot be consumed.
pub(super) fn complete_closed_output_sse(
    stream: &[u8], tool: &str, model: &str,
) -> Result<(Value, Option<Value>), &'static str> {
    let mut decoder = Decoder::default();
    let mut response = Response::default();
    let mut terminal = None;
    decoder.push(stream, |data, name| {
        if data == b"[DONE]" {
            return if response.completed { Ok(()) } else { Err("stream ended before its receipt") };
        }
        let value: Value = serde_json::from_slice(data).map_err(|_| "invalid Responses evidence")?;
        let kind = value["type"].as_str().ok_or("missing Responses event type")?;
        if !name.is_empty() && kind.as_bytes() != name {
            return Err("Responses event name disagrees with its evidence");
        }
        if kind == "response.function_call_arguments.done" {
            let item = value["output_index"].as_u64().and_then(|index| response.pending.get(&index))
                .ok_or("unexpected closed output arguments")?;
            if value["item_id"] != item["id"] || value["arguments"] != item["arguments"] {
                return Err("closed output arguments disagree");
            }
        }
        response.event(&value, Collection { tool_limit: 1, text: false, reasoning_events: false })?;
        if kind == "response.completed" {
            terminal = Some(value["response"].clone());
        }
        Ok(())
    })?;
    decoder.finish()?;
    let terminal = terminal.ok_or("provider omitted the closed output receipt")?;
    if terminal["model"] != model || GatewayFunction::identifier(&terminal["id"]).is_none() {
        return Err("invalid closed output receipt identity");
    }
    let mut calls = response.items.iter().filter(|item| item["type"] == "function_call");
    let arguments = calls.next().and_then(|item| GatewayFunction::completed(item, tool))
        .and_then(|call| calls.next().is_none().then_some(call.arguments));
    // Nothing resembling a public message, reasoning or another tool reaches
    // the output journal, even if received alongside the closed choice.
    Ok((json!({"id":terminal["id"],"usage":terminal["usage"]}), arguments))
}

pub(super) fn decode_complete_tool_free_sse(stream: &[u8]) -> Result<(String, Value), &'static str> {
    let mut decoder = Decoder::default();
    let mut response = Response::default();
    let mut terminal = None;
    let event = |data: &[u8], name: &[u8]| {
        if data == b"[DONE]" {
            return if response.completed { Ok(()) } else { Err("stream ended before its receipt") };
        }
        let value: Value = serde_json::from_slice(data).map_err(|_| "invalid Responses evidence")?;
        if !name.is_empty() && value["type"].as_str().map(str::as_bytes) != Some(name) {
            return Err("Responses event name disagrees with its evidence");
        }
        response.event(&value, Collection { tool_limit: 0, text: true, reasoning_events: false })?;
        if value["type"] == "response.completed" {
            terminal = Some(value["response"].clone());
        }
        Ok(())
    };
    decoder.push(stream, event)?;
    decoder.finish()?;
    let terminal = terminal.ok_or("provider omitted the completed response")?;
    if terminal["output"].as_array().is_none_or(|items| items.iter().any(|item| {
        !matches!(item["type"].as_str(), Some("message" | "reasoning"))
    })) {
        return Err("unsupported output in the tool-free response");
    }
    Ok((response.text, terminal))
}

/// For a reasoning Task, the typed terminal answer is authoritative, never
/// the concatenation of deltas. A preamble may be labelled only at the end.
pub(crate) fn complete_standalone_reasoning_sse(
    stream: &[u8], effort: &str,
) -> Result<(String, Value), &'static str> {
    let (_, terminal) = decode_complete_tool_free_sse(stream)?;
    if !terminal["reasoning"]["effort"].is_null() && terminal["reasoning"]["effort"] != effort {
        return Err("provider reported a different reasoning effort");
    }
    standalone_final_answer(&terminal)
}

pub(crate) fn complete_huggingface_voice_sse(stream: &[u8], model: &str) -> Result<(String, Value), &'static str> {
    let (_, terminal) = decode_complete_tool_free_sse(stream)?;
    if terminal["model"] != model {
        return Err("provider reported a different Voice model");
    }
    standalone_final_answer(&terminal)
}

pub(super) fn standalone_final_answer(terminal: &Value) -> Result<(String, Value), &'static str> {
    let items = terminal["output"].as_array().ok_or("missing final response output")?;
    let mut explicit = None;
    let mut unphased = None;
    for item in items {
        if is_private_response_item(item) {
            continue;
        }
        let target = match &item["phase"] {
            Value::String(phase) if phase == "final_answer" => &mut explicit,
            Value::Null => &mut unphased,
            _ => return Err("unsupported phase in the terminal reasoning response"),
        };
        if target.replace(item).is_some() && item["phase"] == "final_answer" {
            return Err("expected one final response message");
        }
    }
    // Phase is optional on the wire. An unlabelled answer is safe only when
    // it is the sole message and no second unlabelled/public preamble exists.
    let message = explicit.or_else(|| {
        (items.iter().filter(|item| item["type"] == "message").count() == 1)
            .then_some(unphased).flatten()
    }).ok_or("provider omitted an identifiable final answer")?;
    if message["role"] != "assistant" || message["status"] != "completed" {
        return Err("the terminal reasoning message did not complete");
    }
    let content = message["content"].as_array().ok_or("missing final text content")?;
    let mut answer = String::new();
    for part in content {
        if part["type"] != "output_text" {
            return Err("expected only text in the final reasoning message");
        }
        answer.push_str(part["text"].as_str().ok_or("invalid final text content")?);
    }
    if answer.trim().is_empty() {
        return Err("provider omitted the completed reasoning answer");
    }
    // Never return phase samples, summaries or encrypted items to the ledger.
    let raw = &terminal["usage"];
    let mut usage = Map::new();
    for key in ["input_tokens", "output_tokens", "total_tokens", "cost"] {
        if raw[key].is_number() {
            usage.insert(key.into(), raw[key].clone());
        }
    }
    for (group, key) in [
        ("input_tokens_details", "cached_tokens"),
        ("output_tokens_details", "reasoning_tokens"),
    ] {
        if raw[group][key].is_number() {
            let detail = Map::from_iter([(key.to_owned(), raw[group][key].clone())]);
            usage.insert(group.into(), Value::Object(detail));
        }
    }
    Ok((answer, json!({"id": terminal["id"], "usage": usage})))
}

pub fn collect_turn(
    input: &mut impl BufRead,
    output: &mut impl Write,
    tool_limit: usize,
    reasoning_events: bool,
) -> Result<(Vec<Value>, String), &'static str> {
    collect_turn_events(
        input,
        |event| send(output, event),
        tool_limit,
        reasoning_events,
    )
}

pub fn collect_turn_events(
    input: &mut impl BufRead,
    emit: impl FnMut(Value) -> Result<(), &'static str>,
    tool_limit: usize,
    reasoning_events: bool,
) -> Result<(Vec<Value>, String), &'static str> {
    let response = collect(
        input,
        emit,
        Collection {
            tool_limit,
            text: true,
            reasoning_events,
        },
    )?;
    Ok((response.items, response.text))
}

pub fn exact_call<'a>(items: &'a [Value], name: &str) -> Result<(&'a str, &'a str), &'static str> {
    let mut calls = items.iter().filter(|item| item["type"] == "function_call");
    let call = calls.next().ok_or("missing output call")?;
    let call_id = call["call_id"]
        .as_str()
        .filter(|id| !id.is_empty() && id.len() <= 128)
        .ok_or("invalid output call identity")?;
    if calls.next().is_some()
        || call["name"] != name
        || call["status"] != "completed"
        || !call["id"].as_str().is_some_and(|id| !id.is_empty())
    {
        return Err("expected one completed call to the authorized function");
    }
    let arguments = call["arguments"]
        .as_str()
        .ok_or("missing function arguments")?;
    Ok((call_id, arguments))
}

/// Only pass fields accepted by the next Responses input. A stateless call
/// cannot resume a reasoning item that has only a provider-side identifier.
pub fn replay_item(item: &Value, store: Option<bool>) -> Option<Value> {
    let kind = item["type"].as_str()?;
    let fields: &[&str] = match kind {
        "function_call" => &["id", "call_id", "name", "arguments", "status"],
        "message" => &["id", "role", "content", "status", "phase"],
        "reasoning"
            if store != Some(false)
                || item["encrypted_content"]
                    .as_str()
                    .is_some_and(|text| !text.is_empty()) =>
        {
            &["id", "encrypted_content", "summary", "content", "status"]
        }
        _ => return None,
    };
    let mut replay = json!({"type":kind});
    for field in fields {
        if let Some(value) = item.get(field) {
            replay[*field] = value.clone();
        }
    }
    Some(replay)
}

/// A provider that accepts portable Responses history but not stored item IDs.
/// Local call identities remain necessary to associate a tool with its receipt.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PortableReplayProfile {
    store: Option<bool>,
    encrypted_reasoning: bool,
    reasoning_fields: Map<String, Value>,
    thinking_tags: (String, String),
}

impl PortableReplayProfile {
    pub fn valid(&self) -> bool {
        [&self.thinking_tags.0, &self.thinking_tags.1]
            .into_iter()
            .all(|tag| !tag.trim().is_empty() && tag.len() <= 64)
            && self.reasoning_fields.iter().all(|(name, value)| {
                matches!(
                    (name.as_str(), value.as_str()),
                    ("context", Some("auto" | "current_turn" | "all_turns"))
                        | ("summary", Some("auto" | "concise" | "detailed"))
                )
            })
    }

    pub fn render(&self, body: &mut Value) -> Result<(), &'static str> {
        let body = body.as_object_mut().ok_or("invalid portable Responses body")?;
        let history = body
            .get_mut("input")
            .and_then(Value::as_array_mut)
            .ok_or("invalid portable Responses history")?;
        *history = portable_history(std::mem::take(history), Some(self))?;
        if let Some(store) = self.store {
            body.insert("store".into(), json!(store));
        } else {
            body.remove("store");
        }
        if !self.reasoning_fields.is_empty() {
            body.insert("reasoning".into(), Value::Object(self.reasoning_fields.clone()));
        }
        if self.encrypted_reasoning {
            body.insert("include".into(), json!(["reasoning.encrypted_content"]));
        }
        Ok(())
    }
}

/// Strip remote IDs and private state when changing physical providers.
pub fn portable_cross_provider_history(history: Vec<Value>) -> Result<Vec<Value>, &'static str> {
    portable_history(history, None)
}

fn portable_history(
    history: Vec<Value>,
    same_lane: Option<&PortableReplayProfile>,
) -> Result<Vec<Value>, &'static str> {
    let mut portable = Vec::new();
    for item in history {
        if same_lane.is_none() && is_private_response_item(&item) {
            continue;
        }
        match item["type"].as_str() {
            Some("function_call") => {
                let part = item.as_object().ok_or("invalid portable function call")?;
                let mut call = json!({"type":"function_call"});
                for key in ["name", "arguments", "call_id"] {
                    let value = part.get(key).and_then(Value::as_str).ok_or("invalid portable function call")?;
                    call[key] = json!(value);
                }
                portable.push(call);
            }
            Some("message") if item["role"] == "assistant" => {
                let parts = item["content"].as_array().ok_or("invalid portable assistant message")?;
                for part in parts {
                    if part["type"] != "output_text" {
                        continue;
                    }
                    let text = part["text"].as_str().ok_or("invalid portable assistant text")?;
                    portable.push(json!({"role":"assistant","content":text}));
                }
            }
            Some("reasoning") => {
                if let Some(profile) = same_lane {
                    let summary = reasoning_parts(&item, "summary", "summary_text")?;
                    let raw = reasoning_parts(&item, "content", "reasoning_text")?;
                    if !raw.is_empty() {
                        // The SDK made a same-lane exception for raw CoT. It can only
                        // be replayed as a reasoning item when it carries its own ID.
                        let identity = item["id"].as_str().filter(|value| !value.is_empty())
                            .ok_or("missing identity for raw Responses reasoning")?;
                        let mut reasoning = json!({"id":identity,"type":"reasoning",
                                                   "summary":summary,"content":raw});
                        if let Some(encrypted) = item["encrypted_content"].as_str()
                            .filter(|value| profile.encrypted_reasoning && !value.is_empty()) {
                            reasoning["encrypted_content"] = json!(encrypted);
                        }
                        portable.push(reasoning);
                    } else {
                        for part in summary {
                            let text = part["text"].as_str().ok_or("invalid Responses reasoning summary")?;
                            portable.push(json!({"role":"assistant","content":format!(
                                "{}\n{}\n{}", profile.thinking_tags.0, text, profile.thinking_tags.1,
                            )}));
                        }
                    }
                }
            }
            _ => portable.push(item),
        }
    }
    Ok(portable)
}

fn reasoning_parts(item: &Value, key: &str, part_type: &str) -> Result<Vec<Value>, &'static str> {
    let Some(parts) = item.get(key).filter(|parts| !parts.is_null()) else {
        return Ok(Vec::new());
    };
    parts.as_array().ok_or("invalid Responses reasoning parts")?.iter()
        .filter(|part| part["type"] == part_type)
        .filter_map(|part| match part["text"].as_str() {
            Some("") => None,
            Some(text) => Some(Ok(json!({"type":part_type,"text":text}))),
            None => Some(Err("invalid Responses reasoning text")),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{Engine as _, engine::general_purpose::STANDARD};

    #[test]
    fn stateless_replay_retains_only_portable_provider_state() {
        let mut item =
            json!({"type":"reasoning","id":"opaque","summary":[],"risk_score":"not input"});
        assert!(replay_item(&item, Some(false)).is_none());
        item["encrypted_content"] = json!("");
        assert!(replay_item(&item, Some(false)).is_none());
        item["encrypted_content"] = json!("synthetic-state");
        assert_eq!(
            replay_item(&item, Some(false)),
            Some(json!({
                "type":"reasoning","id":"opaque","summary":[],"encrypted_content":"synthetic-state",
            }))
        );
    }

    #[test]
    fn portable_response_history_keeps_call_identity_but_not_remote_item_ids() {
        let profile: PortableReplayProfile = serde_json::from_value(json!({
            "store":null,
            "encrypted_reasoning":false,
            "reasoning_fields":{},
            "thinking_tags":["<thought>","</thought>"],
        })).unwrap();
        let history = json!([
            {"role":"user","content":"Read the file"},
            {"id":"reasoning-1","type":"reasoning","summary":[{"type":"summary_text","text":"Check the page"}],
             "encrypted_content":"do-not-forward"},
            {"id":"message-1","type":"message","role":"assistant","status":"completed",
             "content":[{"type":"output_text","text":"Checking"}]},
            {"id":"function-1","type":"function_call","call_id":"local-call-1","name":"read",
             "arguments":"{}","status":"completed"},
            {"type":"function_call_output","call_id":"local-call-1","output":"A test file"},
        ]);
        let mut body = json!({"store":false,"input":history,"stream":true});
        assert!(profile.valid());
        profile.render(&mut body).unwrap();
        assert!(body.get("store").is_none());
        assert!(body.get("include").is_none());
        assert_eq!(body["input"], json!([
            {"role":"user","content":"Read the file"},
            {"role":"assistant","content":"<thought>\nCheck the page\n</thought>"},
            {"role":"assistant","content":"Checking"},
            {"type":"function_call","call_id":"local-call-1","name":"read","arguments":"{}"},
            {"type":"function_call_output","call_id":"local-call-1","output":"A test file"},
        ]));
        let fallback = portable_cross_provider_history(history.as_array().unwrap().clone()).unwrap();
        assert_eq!(fallback.len(), 4);
        assert!(!json!(fallback).to_string().contains("Check the page"));
        assert_eq!(fallback[2]["call_id"], fallback[3]["call_id"]);
    }

    #[test]
    fn raw_reasoning_round_trips_only_with_the_same_provider_lane() {
        let profile: PortableReplayProfile = serde_json::from_value(json!({
            "store":false,
            "encrypted_reasoning":true,
            "reasoning_fields":{"summary":"auto"},
            "thinking_tags":["<think>","</think>"],
        })).unwrap();
        let item = json!({"id":"reasoning-1","type":"reasoning","summary":[],
                         "content":[{"type":"reasoning_text","text":"opaque trace"}],
                         "encrypted_content":"signed-state","unknown":"output-only"});
        let mut body = json!({"input":[item.clone()]});
        profile.render(&mut body).unwrap();
        assert_eq!(body["input"][0]["id"], "reasoning-1");
        assert_eq!(body["input"][0]["encrypted_content"], "signed-state");
        assert_eq!(body["input"][0]["content"][0]["text"], "opaque trace");
        assert!(body["input"][0].get("unknown").is_none());
        assert_eq!(body["include"], json!(["reasoning.encrypted_content"]));
        assert!(portable_cross_provider_history(vec![item]).unwrap().is_empty());
    }

    #[test]
    fn journals_fragments_only_until_a_complete_responses_result() {
        let text = concat!(
            "\u{feff}: keepalive\r\n",
            "event: response.output_text.delta\r\n",
            "data: {\"type\":\"response.output_text.delta\",\r\n",
            "data: \"delta\":\"été\"}\r\n\r\n",
        );
        let completed = "data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"output\":[]}}\n\n";
        let late = "data: {\"type\":\"response.output_text.delta\",\"delta\":\"late\"}\n\n";
        let cut = text.find('é').unwrap() + 1;
        let (prefix, suffix) = text.as_bytes().split_at(cut);
        for (tail, terminal) in [
            ("", "error"),
            (completed, "complete"),
            (&format!("{completed}{late}"), "error"),
        ] {
            let mut input = Vec::new();
            for chunk in [prefix, suffix, tail.as_bytes()] {
                send(&mut input, json!({"chunk":STANDARD.encode(chunk)})).unwrap();
            }
            send(&mut input, json!({"kind":"end"})).unwrap();
            let mut output = Vec::new();
            run_journal(&mut input.as_slice(), &mut output).unwrap();
            let frames: Vec<Value> = output
                .lines()
                .map(|line| serde_json::from_str(&line.unwrap()).unwrap())
                .collect();
            let messages: Vec<_> = frames
                .iter()
                .filter(|frame| frame["kind"] == "message")
                .collect();
            assert_eq!(messages.len(), 1);
            assert_eq!(messages[0]["message"]["content"], "été");
            assert_eq!(frames.last().unwrap()["kind"], terminal);
        }
    }

    #[test]
    fn keeps_private_message_phases_out_of_the_native_answer() {
        let mut events = Vec::new();
        let mut items = Vec::new();
        for (index, (phase, text)) in [
            ("analysis", "private analysis"),
            ("commentary", "private commentary"),
            ("final_answer", "visible answer"),
        ].into_iter().enumerate() {
            let id = format!("message-{index}");
            let item = json!({"type":"message","id":id,"phase":phase,"role":"assistant",
                "status":"completed","content":[{"type":"output_text","text":text}]});
            events.push(json!({"type":"response.output_item.added","output_index":index,"item":{
                "type":"message","id":id,"phase":phase,"role":"assistant","content":[],
            }}));
            events.push(json!({"type":"response.output_text.delta","output_index":index,"item_id":id,
                "content_index":0,"delta":text}));
            events.push(json!({"type":"response.output_item.done","output_index":index,"item":item}));
            items.push(item);
        }
        events.push(json!({"type":"response.completed","response":{"status":"completed","output":[]}}));
        let sse = events.iter().map(|event| format!("data: {event}\n\n")).collect::<String>();
        let mut input = Vec::new();
        send(&mut input, json!({"chunk":STANDARD.encode(sse)})).unwrap();
        send(&mut input, json!({"kind":"end"})).unwrap();

        let mut output = Vec::new();
        run_journal(&mut input.as_slice(), &mut output).unwrap();
        let frames: Vec<Value> = output.lines().map(|line| serde_json::from_str(&line.unwrap()).unwrap()).collect();
        let messages: Vec<_> = frames.iter().filter(|frame| frame["kind"] == "message").collect();
        assert_eq!(messages.len(), 3);
        for (position, content) in [(0, "private analysis"), (1, "private commentary")] {
            assert_eq!(messages[position]["message"]["tool_name"], "thinking");
            assert_eq!(messages[position]["message"]["content"], content);
        }
        assert_eq!(messages[2]["message"]["type"], "text");
        assert_eq!(frames.last().unwrap()["reply"]["text"], "visible answer");

        let mut deltas = Vec::new();
        let (history, answer) = collect_turn_events(&mut input.as_slice(), |event| {
            if event["kind"] == "delta" {
                deltas.push(event);
            }
            Ok(())
        }, 1, true).unwrap();
        assert_eq!(answer, "visible answer");
        assert_eq!(history, items);
        assert!(deltas[0]["reasoning_id"].is_string());
        assert!(deltas[1]["reasoning_id"].is_string());
        assert!(deltas[2]["reasoning_id"].is_null());
        assert_eq!(portable_cross_provider_history(history).unwrap(), vec![
            json!({"role":"assistant","content":"visible answer"}),
        ]);
    }

    #[test]
    fn huggingface_voice_accepts_only_the_terminal_answer_from_its_model() {
        let model = "openai/gpt-oss-120b";
        let partial = json!({"type":"response.output_text.delta","delta":"private preview"});
        let terminal = json!({"type":"response.completed","response":{
            "id":"ack-1","status":"completed","model":model,
            "usage":{"input_tokens":9,"output_tokens":6,"cost":0.002},
            "output":[
                {"type":"reasoning","summary":[{"text":"private summary"}]},
                {"type":"message","phase":"commentary","content":[{"type":"output_text","text":"private"}]},
                {"type":"message","role":"assistant","status":"completed",
                 "content":[{"type":"output_text","text":"Final answer"}]},
            ],
        }});
        let frames = |last: &Value| format!("data: {partial}\n\ndata: {last}\n\n");
        // A terminal stream with phase-less visible output is safe when that
        // output is the only message, aside from private reasoning items.
        let mut single = terminal.clone();
        single["response"]["output"].as_array_mut().unwrap().remove(1);
        let (text, receipt) = complete_huggingface_voice_sse(frames(&single).as_bytes(), model).unwrap();
        assert_eq!(text, "Final answer");
        assert_eq!(receipt, json!({"id":"ack-1","usage":{"input_tokens":9,"output_tokens":6,"cost":0.002}}));
        let mut other = terminal;
        other["response"]["model"] = json!("other/model");
        assert!(complete_huggingface_voice_sse(frames(&other).as_bytes(), model).is_err());
        assert!(complete_huggingface_voice_sse(format!("data: {partial}\n\n").as_bytes(), model).is_err());
    }

    #[test]
    fn an_empty_terminal_snapshot_requires_a_completed_tool_item() {
        let added = json!({"type":"response.output_item.added", "output_index":0, "item":{
            "type":"function_call","name":"task_get","call_id":"read","id":"item","arguments":""
        }});
        let first = json!({"type":"response.function_call_arguments.delta", "output_index":0,
                           "item_id":"item", "delta":"{\"task_id\":"});
        let second = json!({"type":"response.function_call_arguments.delta", "output_index":0,
                            "item_id":"item", "delta":"\"sample\"}"});
        let done = json!({"type":"response.output_item.done", "output_index":0, "item":{
            "type":"function_call","name":"task_get","call_id":"read","id":"item",
            "status":"completed","arguments":"{\"task_id\":\"sample\"}"
        }});
        let terminal =
            json!({"type":"response.completed", "response":{"status":"completed","output":[]}});

        let collection = Collection {
            tool_limit: 2,
            text: false,
            reasoning_events: false,
        };
        let assemble = || {
            let mut response = Response::default();
            for event in [&added, &first, &second] {
                response.event(event, collection).unwrap();
            }
            response
        };
        assert!(assemble().event(&terminal, collection).is_err());
        let mut response = assemble();
        response.event(&done, collection).unwrap();
        response.event(&terminal, collection).unwrap();
        assert_eq!(
            exact_call(&response.items, "task_get").unwrap(),
            ("read", "{\"task_id\":\"sample\"}")
        );
    }
}
