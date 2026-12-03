//! Prove one historical Chat Completions task_get and its exact returned value.

use galaris_checkpoint::{RecoveredEffect, RecoveryAction, inspect_completed_chat_task_read};
use serde_json::{Value, json};

use super::{Decoder, decode_frame, plain_request};
use super::task_read::{exact_arguments, exact_result, read_receipt};

fn exact_input(first: &Value, last: &Value, read: &RecoveredEffect, result: &Value) -> Option<()> {
    if !plain_request(first, false) || !first["previous_response_id"].is_null() || !first["conversation"].is_null()
        || (!first["tool_choice"].is_null() && first["tool_choice"] != "auto")
    {
        return None;
    }
    let declared = first["tools"].as_array()?.iter().filter(|tool| {
        tool["type"] == "function" && tool["function"]["name"] == read.tool_name
    }).count();
    let initial = first["messages"].as_array()?;
    let [assistant, returned] = last["messages"].as_array()?.strip_prefix(initial.as_slice())? else { return None };
    let [call] = assistant["tool_calls"].as_array()?.as_slice() else { return None };
    let assistant_fields = assistant.as_object()?;
    if declared != 1 || assistant["role"] != "assistant" || assistant_fields.get("content") != Some(&Value::Null)
        || assistant_fields.len() != 3 || call.as_object()?.len() != 3
        || call["type"] != "function" || call["id"] != read.tool_call_id
        || call["function"].as_object()?.len() != 2 || call["function"]["name"] != read.tool_name
        || !exact_arguments(&call["function"]["arguments"], read)
        || returned["role"] != "tool" || returned["tool_call_id"] != read.tool_call_id
        || returned.as_object()?.len() != 3 || !exact_result(&returned["content"], result)
    {
        return None;
    }
    let (first, last) = (first.as_object()?, last.as_object()?);
    (first.len() == last.len() && first.iter().all(|(key, value)| {
        key == "messages" || last.get(key) == Some(value)
    })).then_some(())
}

#[derive(Default)]
struct ToolProof {
    arguments: String,
    started: bool,
    finished: bool,
    done: bool,
}

impl ToolProof {
    fn event(&mut self, data: &str, model: &str, read: &RecoveredEffect) -> Result<(), &'static str> {
        if self.done {
            return Err("data followed the retained Chat tool terminator");
        }
        if data == "[DONE]" && self.finished {
            self.done = true;
            return Ok(());
        }
        let frame: Value = serde_json::from_str(data).map_err(|_| "invalid retained Chat tool frame")?;
        if frame["object"] != "chat.completion.chunk" || frame["model"] != model
            || frame["id"].as_str() != read.provider_response_id.as_deref()
            || frame.as_object().is_none_or(|fields| fields.keys().any(|key| !matches!(key.as_str(),
                "id" | "created" | "model" | "object" | "system_fingerprint" | "service_tier" | "choices" | "usage"
            )))
        {
            return Err("retained Chat tool frame changed provider identity or content");
        }
        let choice = match frame["choices"].as_array().map(Vec::as_slice) {
            Some([]) if self.finished && frame["usage"].is_object() => return Ok(()),
            Some([choice]) if !self.finished && choice["index"] == 0 => choice,
            _ => return Err("ambiguous retained Chat tool choices"),
        };
        if !choice["logprobs"].is_null() || choice.as_object().is_none_or(|fields| fields.keys().any(|key| {
            !matches!(key.as_str(), "index" | "delta" | "finish_reason" | "logprobs")
        })) {
            return Err("opaque retained Chat tool choice");
        }
        let delta = choice["delta"].as_object().ok_or("missing retained Chat tool delta")?;
        if delta.iter().any(|(key, value)| match key.as_str() {
            "role" => !value.is_null() && value != "assistant",
            "content" => !value.is_null() && value != "",
            "tool_calls" => false,
            _ => true,
        }) {
            return Err("retained Chat tool turn is not a single plain call");
        }
        match delta.get("tool_calls") {
            None | Some(Value::Null) => {}
            Some(calls) => match calls.as_array().map(Vec::as_slice) {
                Some([]) => {}
                Some([call]) => self.call_delta(call, read)?,
                _ => return Err("ambiguous retained Chat tool call list"),
            },
        }
        if !choice["finish_reason"].is_null() {
            if choice["finish_reason"] != "tool_calls" || !self.started
                || !exact_arguments(&Value::String(self.arguments.clone()), read)
            {
                return Err("retained Chat tool call did not finish with its original arguments");
            }
            self.finished = true;
        }
        Ok(())
    }

    fn call_delta(&mut self, call: &Value, read: &RecoveredEffect) -> Result<(), &'static str> {
        if call["index"] != 0 || call.as_object().is_none_or(|fields| {
            fields.keys().any(|key| !matches!(key.as_str(), "index" | "id" | "type" | "function"))
        }) {
            return Err("unexpected retained Chat tool identity or metadata");
        }
        let function = call["function"].as_object().ok_or("missing retained Chat tool function")?;
        if function.keys().any(|key| !matches!(key.as_str(), "name" | "arguments")) {
            return Err("opaque retained Chat tool arguments");
        }
        if self.started {
            if !call["id"].is_null() || !call["type"].is_null()
                || function.get("name").is_some_and(|name| !name.is_null())
            {
                return Err("retained Chat tool identity was repeated or changed");
            }
        } else {
            if call["id"] != read.tool_call_id || call["type"] != "function"
                || function.get("name").and_then(Value::as_str) != Some(read.tool_name.as_str())
            {
                return Err("retained Chat tool call does not match the checkpoint");
            }
            self.started = true;
        }
        if let Some(arguments) = function.get("arguments").filter(|arguments| !arguments.is_null()) {
            self.arguments.push_str(arguments.as_str().ok_or("invalid retained Chat arguments")?);
        }
        Ok(())
    }
}

fn exact_wire(evidence: &Value, read: &RecoveredEffect) -> Option<()> {
    let model = evidence["model"].as_str()?;
    let (headers, chunks) = evidence["first_wire"].as_array()?.split_first()?;
    if headers["phase"] != "headers" || headers["stream"] != true
        || !headers["status"].as_u64().is_some_and(|status| (200..300).contains(&status))
    {
        return None;
    }
    let mut proof = ToolProof::default();
    let mut decoder = Decoder::default();
    for frame in chunks {
        if frame["phase"] != "chunk" {
            return None;
        }
        decode_frame(&mut decoder, &json!({"chunk": frame["data"]}), |data| proof.event(data, model, read)).ok()?;
    }
    decoder.finish().ok()?;
    proof.done.then_some(())
}

pub(super) fn verify(evidence: &Value, run: &str) -> Option<Value> {
    let read = inspect_completed_chat_task_read(evidence["read_checkpoint"].clone(), run).ok()?;
    let RecoveryAction::ReuseReceipt { result } = &read.action else { return None };
    let ledger = &evidence["first"];
    let [stored] = ledger["tool_calls"].as_array()?.as_slice() else { return None };
    if stored["id"] != read.tool_call_id || stored["type"] != "function" || stored["name"] != read.tool_name
        || stored["arguments"].as_object() != Some(&read.arguments)
        || ledger["upstream_id"].as_str() != read.provider_response_id.as_deref()
        || evidence["upstream_id"].as_str() == read.provider_response_id.as_deref()
    {
        return None;
    }
    exact_input(&ledger["body"], &evidence["body"], &read, result)?;
    exact_wire(evidence, &read)?;
    read_receipt(evidence, &read, result)
}
