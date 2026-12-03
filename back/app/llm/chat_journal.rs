//! Assemble one structured Chat Completions reply and its live journal messages.

use std::{
    collections::BTreeMap,
    io::{BufRead, Write},
};

use galaris_runtime_protocol::{receive, send};
use serde::Serialize;
use serde_json::{Value, json};

use crate::sse::{Decoder, decode_frame};

#[derive(Default, Serialize)]
pub struct Call {
    pub id: String,
    pub name: String,
    pub arguments: String,
    #[serde(skip)]
    published_name: String,
}

#[derive(Serialize)]
pub struct ChatTurn {
    pub text: String,
    pub reasoning: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_field: Option<&'static str>,
    pub calls: Vec<Call>,
}

fn bind(field: &mut String, candidate: &Value) -> Result<(), &'static str> {
    if let Some(value) = candidate.as_str().filter(|value| !value.is_empty()) {
        if !field.is_empty() && field != value {
            return Err("Chat changed a streamed tool identity");
        }
        value.clone_into(field);
    }
    Ok(())
}

#[derive(Default)]
struct Chat {
    gateway: bool,
    text: String,
    reasoning: String,
    reasoning_field: Option<&'static str>,
    calls: BTreeMap<u64, Call>,
    finish: Option<String>,
    done: bool,
    inline: Option<InlineThinking>,
    progressive_tools: bool,
}

struct InlineThinking {
    tags: (String, String),
    pending: String,
    thinking: bool,
}

impl InlineThinking {
    fn new(tags: (String, String)) -> Result<Self, &'static str> {
        if [&tags.0, &tags.1]
            .iter()
            .any(|tag| tag.is_empty() || tag.len() > 64)
        {
            return Err("invalid text stream delimiters");
        }
        Ok(Self {
            tags,
            pending: String::new(),
            thinking: false,
        })
    }

    fn feed(
        &mut self,
        content: &str,
        mut emit: impl FnMut(bool, &str) -> Result<(), &'static str>,
    ) -> Result<(), &'static str> {
        let mut data = std::mem::take(&mut self.pending);
        data.push_str(content);
        let mut remaining = data.as_str();
        loop {
            let tag = if self.thinking {
                &self.tags.1
            } else {
                &self.tags.0
            };
            if let Some(index) = remaining.find(tag) {
                emit(self.thinking, &remaining[..index])?;
                self.thinking = !self.thinking;
                remaining = &remaining[index + tag.len()..];
                continue;
            }
            // Hold only a potential delimiter suffix across SSE events, and
            // release all other text immediately on the same logical stream.
            let held = tag
                .char_indices()
                .rev()
                .find_map(|(index, _)| remaining.ends_with(&tag[..index]).then_some(index))
                .unwrap_or_default();
            let (ready, pending) = remaining.split_at(remaining.len() - held);
            emit(self.thinking, ready)?;
            self.pending.push_str(pending);
            return Ok(());
        }
    }
}

fn publish_content(
    target: &mut String,
    thinking: bool,
    content: &str,
    emit: &mut impl FnMut(Value) -> Result<(), &'static str>,
) -> Result<(), &'static str> {
    if content.is_empty() {
        return Ok(());
    }
    target.push_str(content);
    if thinking {
        emit(json!({"type":"tool","tool_name":"thinking","content":content,"stream_id":"thinking"}))
    } else {
        emit(json!({"type":"text","content":content,"stream_id":"text"}))
    }
}

impl Chat {
    fn event(
        &mut self,
        data: &str,
        emit: &mut impl FnMut(Value) -> Result<(), &'static str>,
    ) -> Result<(), &'static str> {
        if self.done {
            return Err("data followed the Chat terminator");
        }
        if data == "[DONE]" {
            if self.finish.is_none() {
                return Err("Chat ended without a finish reason");
            }
            self.done = true;
            return Ok(());
        }
        let frame: Value =
            serde_json::from_str(data).map_err(|_| "invalid Chat completion JSON")?;
        if !frame["error"].is_null() {
            return Err("the provider returned a Chat stream error");
        }
        let choice = match frame["choices"].as_array().map(Vec::as_slice) {
            Some([]) if frame["usage"].is_object() => return Ok(()),
            Some([choice]) if choice["index"] == 0 => choice,
            Some(choices) if self.gateway && !choices.is_empty() => {
                // The raw response carries every choice. The inference journal
                // records the primary choice, as it does for other providers.
                let Some(primary) = choices.iter().find(|choice| choice["index"] == 0) else {
                    return Ok(());
                };
                primary
            }
            _ => return Err("expected one Chat completion choice"),
        };
        let delta = &choice["delta"];
        if !delta.is_object()
            || ((!self.gateway || self.inline.is_some()) && !delta["function_call"].is_null())
        {
            return Err("invalid Chat completion delta");
        }
        let tool_calls = delta["tool_calls"].as_array();
        let reasoning = delta["reasoning_content"]
            .as_str()
            .map(|text| ("reasoning_content", text))
            .or_else(|| delta["reasoning"].as_str().map(|text| ("reasoning", text)));
        let text = delta["content"].as_str();
        let reason = choice["finish_reason"]
            .as_str()
            .filter(|reason| !reason.is_empty());
        if let Some(previous) = &self.finish {
            // Some providers repeat the finish reason alongside the final usage.
            if frame["usage"].is_object()
                && reason == Some(previous)
                && reasoning.is_none_or(|(_, text)| text.is_empty())
                && text.unwrap_or_default().is_empty()
                && tool_calls.is_none_or(Vec::is_empty)
            {
                return Ok(());
            }
            return Err("data followed the Chat finish reason");
        }
        if let Some((field, reasoning)) = reasoning.filter(|(_, text)| !text.is_empty()) {
            self.reasoning_field.get_or_insert(field);
            publish_content(&mut self.reasoning, true, reasoning, emit)?;
        }
        if let Some(text) = text.filter(|text| !text.is_empty()) {
            if let Some(inline) = &mut self.inline {
                inline.feed(text, |thinking, content| {
                    let target = if thinking {
                        &mut self.reasoning
                    } else {
                        &mut self.text
                    };
                    publish_content(target, thinking, content, emit)
                })?;
            } else {
                publish_content(&mut self.text, false, text, emit)?;
            }
        }
        for delta in tool_calls.into_iter().flatten() {
            let index = delta["index"]
                .as_u64()
                .filter(|index| *index < 32)
                .ok_or("invalid Chat tool index")?;
            if delta["type"]
                .as_str()
                .is_some_and(|kind| kind != "function")
            {
                return Err("unexpected Chat tool type");
            }
            if self.progressive_tools
                && let Some(id) = delta["id"].as_str().filter(|id| !id.is_empty())
                && self
                    .calls
                    .iter()
                    .any(|(known, call)| *known != index && call.id == id)
            {
                return Err("invalid Chat tool identity");
            }
            let call = self.calls.entry(index).or_default();
            bind(&mut call.id, &delta["id"])?;
            if self.gateway {
                if let Some(fragment) = delta["function"]["name"].as_str()
                    && fragment != call.name
                {
                    call.name.push_str(fragment);
                }
            } else {
                bind(&mut call.name, &delta["function"]["name"])?;
            }
            let fragment = delta["function"]["arguments"].as_str().unwrap_or_default();
            if !fragment.is_empty() {
                call.arguments.push_str(fragment);
            }
            if self.progressive_tools && !call.id.is_empty() && !call.name.is_empty() {
                if call.published_name != call.name {
                    emit(tool_message(call, index, "snapshot", &call.arguments, None))?;
                    call.published_name.clone_from(&call.name);
                } else if !fragment.is_empty() {
                    emit(tool_message(call, index, "delta", fragment, None))?;
                }
            }
        }
        if let Some(reason) = reason {
            if !(matches!(reason, "tool_calls" | "stop")
                || self.gateway && matches!(reason, "length" | "content_filter" | "function_call"))
                || (reason == "tool_calls" && self.calls.is_empty())
            {
                return Err("Chat did not complete successfully");
            }
            if let Some(inline) = &mut self.inline {
                let target = if inline.thinking {
                    &mut self.reasoning
                } else {
                    &mut self.text
                };
                publish_content(
                    target,
                    inline.thinking,
                    &std::mem::take(&mut inline.pending),
                    emit,
                )?;
            }
            self.finish = Some(reason.to_owned());
            if matches!(reason, "stop" | "tool_calls") {
                self.publish_calls(emit)?;
            }
        }
        Ok(())
    }

    fn publish_calls(
        &self,
        emit: &mut impl FnMut(Value) -> Result<(), &'static str>,
    ) -> Result<(), &'static str> {
        let mut identities = std::collections::BTreeSet::new();
        for (index, call) in &self.calls {
            if call.id.is_empty() || call.name.is_empty() || !identities.insert(&call.id) {
                return Err("invalid Chat tool identity");
            }
            let arguments = serde_json::from_str::<Value>(&call.arguments)
                .ok()
                .filter(Value::is_object);
            emit(tool_message(
                call,
                *index,
                "snapshot",
                &call.arguments,
                arguments,
            ))?;
        }
        Ok(())
    }
}

fn tool_message(
    call: &Call,
    index: u64,
    mode: &str,
    content: &str,
    arguments: Option<Value>,
) -> Value {
    json!({
        "type":"tool","tool_name":call.name,"tool_call_external_id":call.id,
        "tool_arguments":arguments,"content":content,"stream_id":format!("tool:{index}"),
        "stream_mode":mode,
    })
}

#[derive(Clone, Copy)]
enum Output {
    Journal { gateway: bool },
    Delta { reasoning: bool },
}

fn collect(
    input: &mut impl BufRead,
    mut emit: impl FnMut(Value) -> Result<(), &'static str>,
    format: Output,
    inline: Option<InlineThinking>,
    progressive_tools: bool,
) -> Result<ChatTurn, &'static str> {
    let mut chat = Chat {
        gateway: matches!(format, Output::Journal { gateway: true }),
        inline,
        progressive_tools,
        ..Chat::default()
    };
    let mut decoder = Decoder::default();
    loop {
        let frame = receive(input)?;
        if frame["kind"] == "end" {
            break;
        }
        let decoded = decode_frame(&mut decoder, &frame, |data| {
            chat.event(data, &mut |message| {
                match format {
                    Output::Journal { .. } => emit(json!({"kind":"message","message":message})),
                    Output::Delta { .. } if message["type"] == "text" =>
                        emit(json!({"kind":"delta","text":message["content"]})),
                    Output::Delta { reasoning: true } if message["tool_name"] == "thinking" =>
                        emit(json!({
                            "kind":"delta","text":message["content"],"reasoning_id":message["stream_id"],
                        })),
                    Output::Delta { .. } => Ok(()),
                }
            })
        });
        if let Err(message) = decoded {
            if matches!(format, Output::Delta { .. }) {
                emit(json!({"kind":"error","message":message}))?;
            }
            return Err(message);
        }
        emit(json!({"kind":"continue"}))?;
    }
    decoder.finish()?;
    // The existing raw gateway accepts a clean close after a provider finish
    // reason. The specialized native turn still requires the explicit marker.
    if !chat.done && !(chat.gateway && chat.finish.is_some()) {
        return Err("the Chat stream ended without its terminator");
    }
    Ok(ChatTurn {
        text: chat.text,
        reasoning: chat.reasoning,
        reasoning_field: chat.reasoning_field,
        calls: chat.calls.into_values().collect(),
    })
}

pub fn collect_turn(
    input: &mut impl BufRead,
    output: &mut impl Write,
    reasoning_events: bool,
) -> Result<ChatTurn, &'static str> {
    collect_turn_events(input, |event| send(output, event), reasoning_events)
}

pub fn collect_turn_events(
    input: &mut impl BufRead,
    emit: impl FnMut(Value) -> Result<(), &'static str>,
    reasoning_events: bool,
) -> Result<ChatTurn, &'static str> {
    collect_profiled_turn_events(input, emit, reasoning_events, None)
}

pub fn collect_profiled_turn_events(
    input: &mut impl BufRead,
    emit: impl FnMut(Value) -> Result<(), &'static str>,
    reasoning_events: bool,
    thinking_tags: Option<(String, String)>,
) -> Result<ChatTurn, &'static str> {
    collect(
        input,
        emit,
        Output::Delta {
            reasoning: reasoning_events,
        },
        thinking_tags.map(InlineThinking::new).transpose()?,
        false,
    )
}

pub fn run_journal(
    input: &mut impl BufRead,
    output: &mut impl Write,
    gateway: bool,
) -> Result<(), &'static str> {
    journal(input, output, gateway, None, false)
}

pub fn run_text_journal(
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<(), &'static str> {
    let frame = receive(input)?;
    let tags: (String, String) = serde_json::from_value(frame["thinking_tags"].clone())
        .map_err(|_| "invalid text stream delimiters")?;
    journal(
        input,
        output,
        !frame["strict_turn"].as_bool().unwrap_or_default(),
        Some(InlineThinking::new(tags)?),
        frame["progressive_tools"].as_bool().unwrap_or_default(),
    )
}

fn journal(
    input: &mut impl BufRead,
    output: &mut impl Write,
    gateway: bool,
    inline: Option<InlineThinking>,
    progressive_tools: bool,
) -> Result<(), &'static str> {
    match collect(
        input,
        |event| send(output, event),
        Output::Journal { gateway },
        inline,
        progressive_tools,
    ) {
        Ok(reply) => send(output, json!({"kind":"complete","reply":reply})),
        Err(message) => send(output, json!({"kind":"error","message":message})),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{Engine as _, engine::general_purpose::STANDARD};

    #[test]
    fn requires_a_terminal_chat_stream_and_keeps_tool_identity() {
        let start = json!({"choices":[{"index":0,"delta":{"tool_calls":[{
            "index":0,"type":"function","id":"call","function":{"name":"final_result","arguments":"{\"label\":"},
        }]}}]});
        let finish = json!({"choices":[{"index":0,"finish_reason":"tool_calls","delta":{"tool_calls":[{
            "index":0,"function":{"arguments":"\"été\"}"},
        }]}}]});
        let changed = json!({"choices":[{"index":0,"delta":{"tool_calls":[{
            "index":0,"id":"another","function":{"arguments":"\"été\"}"},
        }]}}]});
        for (events, done, outcome) in [
            (vec![&start, &finish], "", "error"),
            (vec![&start, &changed, &finish], "data: [DONE]\n\n", "error"),
            (vec![&start, &finish], "data: [DONE]\n\n", "complete"),
        ] {
            let mut input = Vec::new();
            for event in events {
                let chunk = format!("data: {event}\r\n\r\n");
                send(&mut input, json!({"chunk":STANDARD.encode(chunk)})).unwrap();
            }
            send(&mut input, json!({"chunk":STANDARD.encode(done)})).unwrap();
            send(&mut input, json!({"kind":"end"})).unwrap();
            let mut output = Vec::new();
            run_journal(&mut input.as_slice(), &mut output, false).unwrap();
            let last = output.lines().last().unwrap().unwrap();
            let terminal: Value = serde_json::from_str(&last).unwrap();
            assert_eq!(terminal["kind"], outcome);
            if outcome == "complete" {
                assert_eq!(terminal["reply"]["calls"][0]["id"], "call");
                assert_eq!(
                    terminal["reply"]["calls"][0]["arguments"],
                    r#"{"label":"été"}"#
                );
            }
        }
    }
}
