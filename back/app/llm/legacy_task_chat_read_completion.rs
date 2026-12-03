//! Prove historical Chat Completions reads and their exact returned values.

use galaris_checkpoint::{
    RecoveredEffect, RecoveryAction, inspect_completed_chat_task_read, inspect_completed_chat_task_read_pair,
    inspect_completed_reasoning_chat_task_read,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{Decoder, decode_frame, plain_request};
use super::task_read::{exact_arguments, exact_result, read_receipt, read_receipt_from_exchange};

fn read_value(read: &RecoveredEffect) -> Option<&Value> {
    let RecoveryAction::ReuseReceipt { result } = &read.action else { return None };
    Some(result)
}

fn exact_input(first: &Value, last: &Value, reads: &[RecoveredEffect], reasoning: Option<&str>, initial: bool) -> Option<()> {
    if (initial && !plain_request(first, false)) || !first["previous_response_id"].is_null() || !first["conversation"].is_null()
        || (!first["tool_choice"].is_null() && first["tool_choice"] != "auto")
    {
        return None;
    }
    let tool = &reads.first()?.tool_name;
    let declared = first["tools"].as_array()?.iter().filter(|declaration| {
        declaration["type"] == "function" && declaration["function"]["name"] == tool.as_str()
    }).count();
    let initial = first["messages"].as_array()?;
    let (assistant, returned) = last["messages"].as_array()?.strip_prefix(initial.as_slice())?.split_first()?;
    let calls = assistant["tool_calls"].as_array()?;
    let assistant_fields = assistant.as_object()?;
    if declared != 1 || assistant["role"] != "assistant" || assistant_fields.get("content") != Some(&Value::Null)
        || assistant_fields.len() != 3 + usize::from(reasoning.is_some())
        || assistant_fields.get("reasoning_content").and_then(Value::as_str) != reasoning
        || returned.len() != reads.len() || calls.len() != reads.len()
    {
        return None;
    }
    for (read, (call, returned)) in reads.iter().zip(calls.iter().zip(returned)) {
        if call.as_object()?.len() != 3 || call["type"] != "function" || call["id"] != read.tool_call_id
            || call["function"].as_object()?.len() != 2 || call["function"]["name"] != read.tool_name
            || !exact_arguments(&call["function"]["arguments"], read)
            || returned["role"] != "tool" || returned["tool_call_id"] != read.tool_call_id
            || returned.as_object()?.len() != 3 || !exact_result(&returned["content"], read_value(read)?)
        {
            return None;
        }
    }
    let (first, last) = (first.as_object()?, last.as_object()?);
    (first.len() == last.len() && first.iter().all(|(key, value)| {
        key == "messages" || last.get(key) == Some(value)
    })).then_some(())
}

#[derive(Default)]
struct ToolProof {
    calls: [ToolCallProof; 2],
    reasoning_bytes: usize,
    usage: Option<Value>,
    capture_usage: bool,
    finished: bool,
    done: bool,
}

impl ToolProof {
    fn event(&mut self, data: &str, model: &str, reads: &[RecoveredEffect], reasoning: Option<&str>) -> Result<(), &'static str> {
        if self.done {
            return Err("data followed the retained Chat tool terminator");
        }
        if data == "[DONE]" && self.finished {
            self.done = true;
            return Ok(());
        }
        let frame: Value = serde_json::from_str(data).map_err(|_| "invalid retained Chat tool frame")?;
        if frame["object"] != "chat.completion.chunk" || frame["model"] != model
            || frame["id"].as_str() != reads.first().and_then(|read| read.provider_response_id.as_deref())
            || frame.as_object().is_none_or(|fields| fields.keys().any(|key| !matches!(key.as_str(),
                "id" | "created" | "model" | "object" | "system_fingerprint" | "service_tier" | "choices" | "usage"
            )))
        {
            return Err("retained Chat tool frame changed provider identity or content");
        }
        let choice = match frame["choices"].as_array().map(Vec::as_slice) {
            Some([]) if self.finished && frame["usage"].is_object() => {
                if self.capture_usage && self.usage.replace(frame["usage"].clone()).is_some() {
                    return Err("duplicate retained tool usage");
                }
                return Ok(());
            }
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
            "reasoning_content" => reasoning.is_none() || self.calls[0].started || !value.is_string(),
            _ => true,
        }) {
            return Err("retained Chat tool turn has extra or unsupported content");
        }
        if let Some(thought) = delta.get("reasoning_content").and_then(Value::as_str) {
            if delta.get("tool_calls").is_some_and(|calls| !calls.is_null())
                || !reasoning.and_then(|expected| expected.get(self.reasoning_bytes..))
                    .is_some_and(|expected| expected.starts_with(thought))
            {
                return Err("retained Chat tool thinking did not match the checkpoint");
            }
            self.reasoning_bytes += thought.len();
        }
        match delta.get("tool_calls") {
            None | Some(Value::Null) => {}
            Some(calls) => {
                let mut last_index = None;
                for call in calls.as_array().ok_or("invalid retained Chat tool call list")? {
                    let index = call["index"].as_u64().and_then(|index| usize::try_from(index).ok())
                        .filter(|&index| index < reads.len() && index < self.calls.len())
                        .ok_or("ambiguous retained tool index")?;
                    if last_index.is_some_and(|last| last >= index)
                        || self.calls[..index].iter().any(|preceding| !preceding.started)
                    {
                        return Err("unexpected retained Chat tool order");
                    }
                    self.calls[index].delta(call, &reads[index])?;
                    last_index = Some(index);
                }
            }
        }
        if !choice["finish_reason"].is_null() {
            if choice["finish_reason"] != "tool_calls" || reads.iter().zip(&self.calls).any(|(read, call)| {
                !call.started || !exact_arguments(&Value::String(call.arguments.clone()), read)
            })
            {
                return Err("retained Chat tool call did not finish with its original arguments");
            }
            self.finished = true;
        }
        Ok(())
    }
}

#[derive(Default)]
struct ToolCallProof {
    arguments: String,
    started: bool,
}

impl ToolCallProof {
    fn delta(&mut self, call: &Value, read: &RecoveredEffect) -> Result<(), &'static str> {
        if call.as_object().is_none_or(|fields| {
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

fn exact_wire(
    wire: &Value, model: &str, reads: &[RecoveredEffect], reasoning: Option<&str>, expected_usage: Option<&Value>,
) -> Option<()> {
    let (headers, chunks) = wire.as_array()?.split_first()?;
    if headers["phase"] != "headers" || headers["stream"] != true
        || !headers["status"].as_u64().is_some_and(|status| (200..300).contains(&status))
    {
        return None;
    }
    let mut proof = ToolProof { capture_usage: expected_usage.is_some(), ..ToolProof::default() };
    let mut decoder = Decoder::default();
    for frame in chunks {
        if frame["phase"] != "chunk" {
            return None;
        }
        decode_frame(&mut decoder, &json!({"chunk": frame["data"]}), |data| {
            proof.event(data, model, reads, reasoning)
        }).ok()?;
    }
    decoder.finish().ok()?;
    (proof.done && reasoning.is_none_or(|expected| proof.reasoning_bytes == expected.len())
        && expected_usage.is_none_or(|usage| proof.usage.as_ref() == Some(usage))).then_some(())
}

fn exact_wire_call(wire: &Value, call: &Value) -> Option<()> {
    let id = call.as_str().filter(|id| !id.is_empty())?;
    let headers = wire.as_array()?.first()?["headers"].as_object()?;
    let mut matching = headers
        .iter()
        .filter(|(key, _)| key.eq_ignore_ascii_case("x-galaris-llm-call-id"));
    (matching.next()?.1.as_str() == Some(id) && matching.next().is_none()).then_some(())
}

struct ChatReadLink<'a> {
    ledger: &'a Value,
    wire: &'a Value,
    next_body: &'a Value,
    next_wire: &'a Value,
    next_call: &'a Value,
    next_response: &'a Value,
}

fn prove_link(
    evidence: &Value, link: ChatReadLink<'_>, reads: &[RecoveredEffect], reasoning: Option<&str>,
    initial: bool, require_usage: bool,
) -> Option<()> {
    let ledger = link.ledger;
    let stored = ledger["tool_calls"].as_array()?;
    let first = reads.first()?;
    if stored.len() != reads.len() || ledger["upstream_id"].as_str() != first.provider_response_id.as_deref()
        || link.next_response.as_str() == first.provider_response_id.as_deref()
        || reads.iter().zip(stored).any(|(read, stored)| {
            stored["id"] != read.tool_call_id || stored["type"] != "function" || stored["name"] != read.tool_name
                || stored["arguments"].as_object() != Some(&read.arguments)
        })
    {
        return None;
    }
    if matches!(evidence["provider_code"].as_str(), Some("mistral" | "deepseek")) {
        exact_wire_call(link.wire, &ledger["physical_id"])?;
        exact_wire_call(link.next_wire, link.next_call)?;
    }
    if let Some(thought) = reasoning {
        if ledger["reasoning"] != thought {
            return None;
        }
    }
    exact_input(&ledger["body"], link.next_body, reads, reasoning, initial)?;
    exact_wire(link.wire, evidence["model"].as_str()?, reads, reasoning, require_usage.then_some(&ledger["wire_usage"]))
}

fn verify_exchange_with_reasoning(
    evidence: &Value, reads: &[RecoveredEffect], reasoning: Option<&str>,
) -> Option<()> {
    prove_link(evidence, ChatReadLink {
        ledger: &evidence["first"], wire: &evidence["first_wire"], next_body: &evidence["body"],
        next_wire: &evidence["wire"], next_call: &evidence["call_id"], next_response: &evidence["upstream_id"],
    }, reads, reasoning, true, reasoning.is_some() || reads.len() == 2)
}

pub(super) fn verify_exchange(evidence: &Value, read: &RecoveredEffect) -> Option<()> {
    verify_exchange_with_reasoning(evidence, std::slice::from_ref(read), None)
}

pub(super) fn verify(evidence: &Value, run: &str) -> Option<Value> {
    if evidence["provider_code"] == "deepseek" {
        let (read, thinking) = inspect_completed_reasoning_chat_task_read(evidence["read_checkpoint"].clone(), run).ok()?;
        let RecoveryAction::ReuseReceipt { result } = &read.action else { return None };
        verify_exchange_with_reasoning(evidence, std::slice::from_ref(&read), Some(&thinking))?;
        let mut receipt = read_receipt(evidence, &read, result)?;
        receipt["first_thinking_sha256"] = json!(format!("{:x}", Sha256::digest(thinking.as_bytes())));
        return Some(receipt);
    }
    if !evidence["second"].is_null() {
        return verify_sequential(evidence, run);
    }
    if evidence["read_checkpoint"]["data"]["effects"].as_array().is_some_and(|effects| effects.len() == 2) {
        if evidence["provider_code"] != "mistral" || evidence["model"] != "mistral-small-2503"
            || evidence["first"]["body"]["parallel_tool_calls"] != true
        {
            return None;
        }
        let reads = inspect_completed_chat_task_read_pair(evidence["read_checkpoint"].clone(), run, false).ok()?;
        verify_exchange_with_reasoning(evidence, &reads, None)?;
        return reads.iter().map(|read| read_receipt(evidence, read, read_value(read)?)).collect::<Option<Vec<_>>>()
            .map(Value::Array);
    }
    let read = inspect_completed_chat_task_read(evidence["read_checkpoint"].clone(), run).ok()?;
    let RecoveryAction::ReuseReceipt { result } = &read.action else { return None };
    verify_exchange(evidence, &read)?;
    read_receipt(evidence, &read, result)
}

fn verify_sequential(evidence: &Value, run: &str) -> Option<Value> {
    let (first, second) = (&evidence["first"], &evidence["second"]);
    if evidence["provider_code"] != "mistral" || evidence["model"] != "mistral-small-2503"
        || first["body"]["parallel_tool_calls"] != false
        || first["upstream_id"] == evidence["upstream_id"] || !evidence["reasoning"].as_str()?.is_empty()
    {
        return None;
    }
    let [left, right] = inspect_completed_chat_task_read_pair(evidence["read_checkpoint"].clone(), run, true).ok()?;
    // Each next request must extend the entire earlier one, not a reconstruction
    // from Task state. Thus the middle request is checked in both links.
    prove_link(evidence, ChatReadLink {
        ledger: first, wire: &evidence["first_wire"], next_body: &second["body"],
        next_wire: &evidence["second_wire"], next_call: &second["physical_id"], next_response: &second["upstream_id"],
    }, std::slice::from_ref(&left), None, true, true)?;
    prove_link(evidence, ChatReadLink {
        ledger: second, wire: &evidence["second_wire"], next_body: &evidence["body"],
        next_wire: &evidence["wire"], next_call: &evidence["call_id"], next_response: &evidence["upstream_id"],
    }, std::slice::from_ref(&right), None, false, true)?;
    Some(json!([
        read_receipt_from_exchange(first, &left, read_value(&left)?)?,
        read_receipt_from_exchange(second, &right, read_value(&right)?)?,
    ]))
}
