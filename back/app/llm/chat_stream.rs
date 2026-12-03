use std::io::{Read, Write};

use serde::Serialize;
use serde_json::Value;

use crate::{responses_stream::FunctionArguments, sse::Decoder};

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Frame<'a> {
    Chunk {
        payload: &'a Value,
        text: Option<&'a str>,
    },
    Done,
    Failure {
        message: &'static str,
    },
}

fn emit(output: &mut impl Write, frame: Frame<'_>) -> Result<(), &'static str> {
    serde_json::to_writer(&mut *output, &frame).map_err(|_| "could not encode stream frame")?;
    writeln!(output)
        .and_then(|()| output.flush())
        .map_err(|_| "could not return stream frame")
}

fn empty(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::String(value) => value.is_empty(),
        Value::Array(value) => value.is_empty(),
        Value::Object(value) => value.is_empty(),
        _ => false,
    }
}

#[derive(Default)]
struct TextStream {
    finish_reason: Option<String>,
    has_text: bool,
    done: bool,
}

impl TextStream {
    fn event(&mut self, data: &[u8], output: &mut impl Write) -> Result<bool, &'static str> {
        let data = std::str::from_utf8(data).map_err(|_| "invalid native chat stream UTF-8")?;
        if data.trim() == "[DONE]" {
            if self.finish_reason.as_deref() != Some("stop") || !self.has_text {
                return Err("the native chat stream did not finish with a complete text answer");
            }
            self.done = true;
            emit(output, Frame::Done)?;
            return Ok(true);
        }

        let payload: Value =
            serde_json::from_str(data).map_err(|_| "invalid native chat stream JSON")?;
        if !payload.is_object() {
            return Err("invalid native chat stream data");
        }
        // The gateway classifies provider errors for its shared accounting.
        if !payload["error"].is_null() {
            emit(
                output,
                Frame::Chunk {
                    payload: &payload,
                    text: None,
                },
            )?;
            return Ok(false);
        }
        let text = self.text_delta(&payload)?;
        emit(
            output,
            Frame::Chunk {
                payload: &payload,
                text,
            },
        )?;
        Ok(true)
    }

    fn text_delta<'a>(&mut self, payload: &'a Value) -> Result<Option<&'a str>, &'static str> {
        let usage = payload["usage"].is_object();
        let choice = match payload["choices"].as_array().map(Vec::as_slice) {
            Some([]) if usage => return Ok(None),
            Some([choice]) if choice["index"].as_i64() == Some(0) => choice,
            _ => return Err("expected one text choice before the end of the native chat stream"),
        };
        let delta = choice["delta"]
            .as_object()
            .ok_or("missing native chat delta")?;
        if ["tool_calls", "function_call"]
            .iter()
            .any(|key| delta.get(*key).is_some_and(|value| !empty(value)))
        {
            return Err("the native chat stream returned a tool choice");
        }
        let text = match delta.get("content") {
            None | Some(Value::Null) => None,
            Some(Value::String(text)) => Some(text.as_str()),
            _ => return Err("the native chat stream returned non-text content"),
        };
        let reason = match &choice["finish_reason"] {
            Value::Null => None,
            Value::String(reason) if reason.is_empty() => None,
            Value::String(reason) => Some(reason.as_str()),
            _ => return Err("invalid native chat finish reason"),
        };
        if let Some(previous) = self.finish_reason.as_deref() {
            // OpenRouter can repeat the terminal choice in its accounting frame.
            if usage
                && reason == Some(previous)
                && delta
                    .iter()
                    .all(|(key, value)| empty(value) || (key == "role" && value == "assistant"))
            {
                return Ok(None);
            }
            return Err("the native chat stream changed its terminal choice");
        }
        self.finish_reason = reason.map(str::to_owned);
        self.has_text |= text.is_some_and(|text| !text.trim().is_empty());
        Ok(text)
    }
}

fn decode(
    mut input: impl Read,
    mut event: impl FnMut(&[u8], &[u8]) -> Result<(), &'static str>,
) -> Result<(), &'static str> {
    let mut buffer = [0; 8192];
    let mut decoder = Decoder::default();
    loop {
        let size = input
            .read(&mut buffer)
            .map_err(|_| "could not read upstream stream")?;
        if size == 0 {
            break;
        }
        decoder.push(&buffer[..size], &mut event)?;
    }
    decoder.finish()
}

fn protocol_event(
    data: &[u8],
    event: &[u8],
    arguments: Option<&mut FunctionArguments>,
    output: &mut impl Write,
) -> Result<(), &'static str> {
    let text = std::str::from_utf8(data).map_err(|_| "invalid provider stream UTF-8")?;
    let text = text.trim();
    if text.is_empty() {
        return Ok(());
    }
    let payload = if text == "[DONE]" {
        None
    } else {
        let mut payload: Value =
            serde_json::from_str(text).map_err(|_| "invalid provider stream JSON")?;
        if !payload.is_object() {
            return Err("invalid provider stream payload");
        }
        if let Some(arguments) = arguments
            && let Some(suffix) = arguments.complete(&mut payload)?
        {
            write_protocol_event(
                Some(&suffix),
                "response.function_call_arguments.delta",
                output,
            )?;
        }
        Some(payload)
    };
    let name = std::str::from_utf8(event).map_err(|_| "invalid provider event name")?;
    write_protocol_event(payload.as_ref(), name, output)
}

fn write_protocol_event(
    payload: Option<&Value>,
    name: &str,
    output: &mut impl Write,
) -> Result<(), &'static str> {
    if !name.is_empty() {
        writeln!(output, "event: {name}").map_err(|_| "could not return the provider event")?;
    }
    if let Some(payload) = payload {
        output
            .write_all(b"data: ")
            .map_err(|_| "could not return the provider event")?;
        serde_json::to_writer(&mut *output, payload)
            .map_err(|_| "could not return the provider event")?;
        writeln!(output).map_err(|_| "could not return the provider event")?;
    } else {
        writeln!(output, "data: [DONE]").map_err(|_| "could not return the provider terminator")?;
    }
    writeln!(output)
        .and_then(|()| output.flush())
        .map_err(|_| "could not return the provider event")
}

pub fn relay(input: impl Read, output: &mut impl Write) -> Result<(), &'static str> {
    let mut stream = TextStream::default();
    const PROVIDER_ERROR: &str = "upstream returned an error frame";
    let decoded = decode(input, |data, _| {
        if stream.done {
            return Err("data followed the native chat stream terminator");
        }
        if !stream.event(data, output)? {
            return Err(PROVIDER_ERROR);
        }
        Ok(())
    });
    match decoded {
        Err(PROVIDER_ERROR) => Ok(()), // The error frame was already relayed.
        Err(message) => emit(output, Frame::Failure { message }),
        Ok(()) if !stream.done => emit(
            output,
            Frame::Failure {
                message: "the native chat stream ended without its terminator",
            },
        ),
        Ok(()) => Ok(()),
    }
}

pub fn relay_protocol(
    input: impl Read,
    output: &mut impl Write,
    normalize_responses: bool,
) -> Result<(), &'static str> {
    let mut arguments = FunctionArguments::default();
    decode(input, |data, event| {
        protocol_event(
            data,
            event,
            normalize_responses.then_some(&mut arguments),
            output,
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct OneByte<'a>(&'a [u8]);

    impl Read for OneByte<'_> {
        fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
            let size = buffer.len().min(1);
            self.0.read(&mut buffer[..size])
        }
    }

    fn frames(input: &str) -> Vec<Value> {
        let mut output = Vec::new();
        relay(OneByte(input.as_bytes()), &mut output).unwrap();
        String::from_utf8(output)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    const TEXT: &str = "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"début\"},\"finish_reason\":\"stop\"}]}\n\n";

    #[test]
    fn parses_multiline_events_split_across_reads() {
        let stream = concat!(
            "\u{feff}: keepalive\r\n",
            "data: {\"choices\":[\r\n",
            "data: {\"index\":0,\"delta\":{\"content\":\"début\"},\"finish_reason\":\"stop\"}]}\r\n\r\n",
            "data: [DONE]\r\r",
        );
        let events = frames(stream);
        assert_eq!(events.len(), 2);
        assert_eq!(events[0]["text"], "début");
        assert_eq!(events[1]["kind"], "done");
    }

    #[test]
    fn requires_a_terminal_event_and_rejects_trailing_data() {
        let events = frames(&format!("{TEXT}data: [DONE]\n"));
        assert_eq!(events[0]["kind"], "chunk");
        assert_eq!(events[1]["kind"], "failure");

        let events = frames(&format!("{TEXT}data: [DONE]\n\ndata: [DONE]"));
        assert_eq!(events[1]["kind"], "done");
        assert_eq!(events[2]["kind"], "failure");
    }

    #[test]
    fn relays_named_response_events_without_a_chat_terminator() {
        let stream = concat!(
            ": heartbeat\r\n",
            "event: response.function_call_arguments.delta\r\n",
            "data: {\"type\":\"response.function_call_arguments.delta\",\r\n",
            "data: \"delta\":\"{\\\"text\\\":\\\"été\\\"}\"}\r\n\r\n",
            "event: response.completed\n",
            "data: {\"type\":\"response.completed\"}\n\n",
        );
        let mut output = Vec::new();
        relay_protocol(OneByte(stream.as_bytes()), &mut output, false).unwrap();
        let output = String::from_utf8(output).unwrap();
        let lines: Vec<_> = output.lines().collect();
        assert_eq!(lines[0], "event: response.function_call_arguments.delta");
        let tool: Value = serde_json::from_str(lines[1].strip_prefix("data: ").unwrap()).unwrap();
        assert_eq!(tool["delta"], r#"{"text":"été"}"#);
        assert_eq!(lines[3], "event: response.completed");
        assert_eq!(lines[4], r#"data: {"type":"response.completed"}"#);

        assert!(
            relay_protocol(
                "data: {\"type\":\"response.completed\"}\n".as_bytes(),
                &mut Vec::new(),
                false,
            )
            .is_err()
        );
    }

    #[test]
    fn normalizes_only_a_suffix_and_keeps_response_sequence_numbers() {
        let prefix = concat!(
            "data: {\"type\":\"response.output_item.added\",\"sequence_number\":4,",
            "\"output_index\":0,\"item\":{\"type\":\"function_call\",\"id\":\"read\"}}\n\n",
            "data: {\"type\":\"response.function_call_arguments.delta\",\"sequence_number\":5,",
            "\"item_id\":\"read\",\"output_index\":0,\"delta\":\"{\"}\n\n",
        );
        for final_arguments in ["{\"title\":\"été\"}", "{}", "[]"] {
            let done = serde_json::json!({
                "type":"response.function_call_arguments.done", "sequence_number":6,
                "item_id":"read", "output_index":0, "arguments":final_arguments,
            });
            let stream = format!("{prefix}data: {done}\n\n");
            let mut output = Vec::new();
            let result = relay_protocol(OneByte(stream.as_bytes()), &mut output, true);
            let text = String::from_utf8(output).unwrap();
            let events: Vec<Value> = text
                .lines()
                .filter_map(|line| line.strip_prefix("data: "))
                .map(|line| serde_json::from_str(line).unwrap())
                .collect();
            if let Some(suffix) = final_arguments.strip_prefix('{') {
                result.unwrap();
                assert_eq!(events.len(), 4);
                assert_eq!(events[2]["delta"], suffix);
                assert_eq!(events[2]["sequence_number"], 6);
                assert_eq!(events[3]["arguments"], final_arguments);
                assert_eq!(events[3]["sequence_number"], 7);
            } else {
                assert!(result.is_err());
                assert_eq!(events.len(), 2);
            }
        }
    }
}
