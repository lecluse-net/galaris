//! One caller function in the qualified Sonnet Chat Completions stream.

use serde_json::{Value, json};

use crate::{responses::GatewayFunction, sse::Decoder, standalone_chat::anthropic_compat_usage};

const MAX_ARGUMENT_BYTES: usize = 64 * 1024;
const INVALID: &str = "Sonnet Chat returned invalid caller-function evidence";

#[derive(Default)]
struct Call {
    id: String,
    arguments: String,
}

impl Call {
    fn append(&mut self, frame: &Value, declared: &str) -> Result<(), &'static str> {
        if frame["index"] != 0 || !frame["function"].is_object() {
            return Err(INVALID);
        }
        let function = &frame["function"];
        if self.id.is_empty() {
            self.id = GatewayFunction::identifier(&frame["id"])
                .ok_or(INVALID)?
                .to_owned();
            if frame["type"] != "function" || function["name"] != declared {
                return Err(INVALID);
            }
        } else if !frame["id"].is_null()
            || !(frame["type"].is_null() || frame["type"] == "function")
            || !function["name"].is_null()
        {
            return Err(INVALID);
        }
        match &function["arguments"] {
            Value::Null => {}
            Value::String(fragment)
                if fragment.len() <= MAX_ARGUMENT_BYTES.saturating_sub(self.arguments.len()) =>
            {
                self.arguments.push_str(fragment)
            }
            _ => return Err(INVALID),
        }
        Ok(())
    }
}

pub(super) fn receipt(
    stream: &[u8],
    model: &str,
    declared: &str,
) -> Result<(String, Value), &'static str> {
    let mut decoder = Decoder::default();
    let mut id = String::new();
    let mut text = String::new();
    let mut call = Call::default();
    let mut stop = None;
    let mut usage = None;
    let mut done = false;
    decoder.push(stream, |data, _| {
        if done {
            return Err(INVALID);
        }
        let data = std::str::from_utf8(data).map_err(|_| INVALID)?;
        if data.trim() == "[DONE]" {
            if stop.is_none() || usage.is_none() {
                return Err(INVALID);
            }
            done = true;
            return Ok(());
        }
        let frame: Value = serde_json::from_str(data).map_err(|_| INVALID)?;
        if frame["model"] != model
            || frame["object"] != "chat.completion.chunk"
            || !frame["error"].is_null()
        {
            return Err(INVALID);
        }
        let next = GatewayFunction::identifier(&frame["id"]).ok_or(INVALID)?;
        if id.is_empty() {
            id = next.to_owned();
        } else if id != next {
            return Err(INVALID);
        }
        match (stop, frame["choices"].as_array().map(Vec::as_slice)) {
            (None, Some([choice])) => {
                let delta = &choice["delta"];
                if choice["index"] != 0
                    || !delta.is_object()
                    || !(delta["role"].is_null() || delta["role"] == "assistant")
                    || ["function_call", "audio", "refusal"]
                        .into_iter()
                        .any(|key| !delta[key].is_null())
                {
                    return Err(INVALID);
                }
                match &delta["content"] {
                    Value::Null => {}
                    Value::String(fragment) if !fragment.contains('\0') => text.push_str(fragment),
                    _ => return Err(INVALID),
                }
                match delta["tool_calls"].as_array().map(Vec::as_slice) {
                    None if delta["tool_calls"].is_null() => {}
                    Some([]) => {}
                    Some([part]) => call.append(part, declared)?,
                    _ => return Err(INVALID),
                }
                stop = match choice["finish_reason"].as_str() {
                    Some("tool_calls") if !call.id.is_empty() && text.trim().is_empty() => {
                        Some(true)
                    }
                    Some("stop") if call.id.is_empty() && !text.trim().is_empty() => Some(false),
                    None if choice["finish_reason"].is_null() => None,
                    _ => return Err(INVALID),
                };
                if !frame["usage"].is_null() {
                    if stop.is_none() {
                        return Err(INVALID);
                    }
                    usage = Some(anthropic_compat_usage(&frame["usage"])?);
                }
            }
            (Some(_), Some([])) if usage.is_none() => {
                usage = Some(anthropic_compat_usage(&frame["usage"])?)
            }
            _ => return Err(INVALID),
        }
        Ok(())
    })?;
    decoder.finish()?;
    if !done {
        return Err(INVALID);
    }
    let output = if stop == Some(true) {
        let item = json!({"type":"function_call", "id":call.id, "call_id":call.id, "name":declared,
            "arguments":call.arguments, "status":"completed"});
        let verified = GatewayFunction::completed(&item, declared).ok_or(INVALID)?;
        if verified.arguments.to_string().contains("\\u0000") {
            return Err(INVALID);
        }
        vec![item]
    } else {
        vec![]
    };
    Ok((
        text,
        json!({"id":id,"usage":usage.ok_or(INVALID)?,"output":output}),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    const MODEL: &str = "claude-sonnet-4-6";
    const TOOL: &str = "inventory_lookup";

    fn stream(frames: &[Value], done: bool) -> Vec<u8> {
        let mut bytes = vec![];
        for value in frames {
            let mut frame = value.clone();
            frame["model"] = MODEL.into();
            frame["id"] = "chat_synthetic".into();
            frame["object"] = "chat.completion.chunk".into();
            bytes.extend_from_slice(format!("data: {frame}\n\n").as_bytes());
        }
        if done {
            bytes.extend_from_slice(b"data: [DONE]\n\n");
        }
        bytes
    }

    #[test]
    fn sonnet_requires_a_single_complete_fragmented_call_and_metered_stop() {
        let first = json!({"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"call_one",
            "type":"function","function":{"name":TOOL,"arguments":"{\"kind\":"}}]}}]});
        let second = json!({"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,
            "function":{"arguments":"\"blue\"}"}}]}}]});
        let stop = json!({"choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]});
        let usage = json!({"choices":[],"usage":{"prompt_tokens":9,"completion_tokens":6,"total_tokens":15}});
        let valid = [first, second, stop, usage];
        let (text, output) = receipt(&stream(&valid, true), MODEL, TOOL).unwrap();
        assert!(text.is_empty());
        assert_eq!(output["output"][0]["call_id"], "call_one");
        assert_eq!(output["output"][0]["arguments"], "{\"kind\":\"blue\"}");
        assert!(receipt(&stream(&valid, false), MODEL, TOOL).is_err());
        assert!(receipt(&stream(&valid[..3], true), MODEL, TOOL).is_err());
        assert!(receipt(&stream(&valid, true), MODEL, "another_tool").is_err());
        let mut duplicate = valid.clone();
        duplicate[1]["choices"][0]["delta"]["tool_calls"][0]["id"] = "call_other".into();
        assert!(receipt(&stream(&duplicate, true), MODEL, TOOL).is_err());
        let mut incomplete = valid;
        incomplete[1]["choices"][0]["delta"]["tool_calls"][0]["function"]["arguments"] =
            "null".into();
        assert!(receipt(&stream(&incomplete, true), MODEL, TOOL).is_err());
    }
}
