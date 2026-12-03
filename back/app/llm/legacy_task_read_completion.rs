//! Verify the original Responses function call and following text request for a historical Task read.

use galaris_checkpoint::{
    RecoveredEffect, RecoveryAction, inspect_completed_chat_document_task_read,
    inspect_completed_document_task_read, inspect_completed_task_read,
    inspect_completed_v4_task_read, inspect_terminal_document_task_read, inspect_terminal_task_read,
};
use serde_json::{Value, json};

use super::{Decoder, decode_frame, plain_request};

fn ids(item: &Value, read: &RecoveredEffect, require_item: bool) -> bool {
    item["type"] == "function_call" && item["name"] == read.tool_name
        && item["call_id"] == read.tool_call_id
        && (item["id"].as_str() == read.provider_item_id.as_deref() || (!require_item && item["id"].is_null()))
        && item.as_object().is_some_and(|fields| {
            fields.keys().all(|key| matches!(key.as_str(), "type" | "id" | "call_id" | "name" | "arguments" | "status"))
        })
}

pub(super) fn exact_arguments(value: &Value, read: &RecoveredEffect) -> bool {
    value.as_str().and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        .and_then(|args| args.as_object().cloned()).as_ref() == Some(&read.arguments)
}

pub(super) fn exact_result(value: &Value, recorded: &Value) -> bool {
    let Some(wire) = value.as_str() else { return false };
    if let Some(recorded) = recorded.as_str() {
        return wire == recorded;
    }
    serde_json::from_str::<Value>(wire).is_ok_and(|parsed| &parsed == recorded)
}

fn exact_input(first: &Value, last: &Value, read: &RecoveredEffect, result: &Value) -> bool {
    if first["store"] != false || !plain_request(first, true) {
        return false;
    }
    let Some(initial) = first["input"].as_array() else { return false };
    let Some(continuation) = last["input"].as_array() else { return false };
    let Some([call, returned]) = continuation.strip_prefix(initial.as_slice()) else { return false };
    if !ids(call, read, false) || !exact_arguments(&call["arguments"], read)
        || (!call["status"].is_null() && call["status"] != "completed")
        || returned["type"] != "function_call_output" || returned["call_id"] != read.tool_call_id
        || returned.as_object().is_none_or(|fields| fields.len() != 3)
        || !exact_result(&returned["output"], result)
    {
        return false;
    }
    match (first.as_object(), last.as_object()) {
        (Some(first), Some(last)) => first.len() == last.len()
            && first.iter().all(|(key, value)| key == "input" || last.get(key) == Some(value)),
        _ => false,
    }
}

#[derive(Default)]
struct ToolProof {
    stage: u8,
    seq: u64,
    arguments: String,
    item: Option<Value>,
    trailer: bool,
}

impl ToolProof {
    fn event(&mut self, data: &str, model: &str, read: &RecoveredEffect) -> Result<(), &'static str> {
        if self.stage == 6 && !self.trailer && data == "[DONE]" {
            self.trailer = true;
            return Ok(());
        }
        let frame: Value = serde_json::from_str(data).map_err(|_| "invalid retained tool data")?;
        if frame["sequence_number"].as_u64() != Some(self.seq) {
            return Err("retained tool sequence incomplete");
        }
        self.seq += 1;
        let response = &frame["response"];
        let response_matches = response["id"].as_str() == read.provider_response_id.as_deref()
            && response["model"] == model && response["object"] == "response";
        let output = response["output"].as_array().map(Vec::as_slice);
        let item = &frame["item"];
        let address = frame["output_index"] == 0 && frame["item_id"].as_str() == read.provider_item_id.as_deref();
        match (self.stage, frame["type"].as_str()) {
            (0, Some("response.created")) if response_matches
                && response["status"] == "in_progress" && output == Some(&[]) => self.stage = 1,
            (1, Some("response.in_progress")) if self.seq == 2 && response_matches
                && response["status"] == "in_progress" && output == Some(&[]) => {}
            (1, Some("response.output_item.added")) if frame["output_index"] == 0
                && ids(item, read, true) && item["status"] == "in_progress"
                && item["arguments"] == "" => self.stage = 2,
            (2, Some("response.function_call_arguments.delta")) if address => {
                self.arguments.push_str(frame["delta"].as_str().ok_or("invalid retained tool arguments")?);
            }
            (2, Some("response.function_call_arguments.done")) if address
                && frame["arguments"] == self.arguments
                && exact_arguments(&frame["arguments"], read) => self.stage = 3,
            (3, Some("response.output_item.done")) if frame["output_index"] == 0
                && ids(item, read, true) && item["status"] == "completed" && item["arguments"] == self.arguments => {
                self.item = Some(item.clone());
                self.stage = 4;
            }
            (4, Some("response.completed")) if response_matches && response["status"] == "completed"
                && (output == Some(&[]) || matches!(output, Some([result]) if Some(result) == self.item.as_ref())) => {
                self.stage = 6;
            }
            _ => return Err("ambiguous retained Responses tool evidence"),
        }
        Ok(())
    }
}

fn exact_wire(evidence: &Value, read: &RecoveredEffect) -> Option<()> {
    let model = evidence["model"].as_str()?;
    let (headers, chunks) = evidence["first_wire"].as_array()?.split_first()?;
    if headers["phase"] != "headers" || headers["stream"] != true
        || !headers["status"].as_i64().is_some_and(|status| (200..300).contains(&status))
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
    (proof.stage == 6).then_some(())
}

pub(super) fn verify(evidence: &Value, run: &str) -> Option<Value> {
    verify_task_read(evidence, run, false)
}

pub(super) fn verify_expired_v4(evidence: &Value, run: &str) -> Option<Value> {
    verify_task_read(evidence, run, true)
}

fn verify_task_read(evidence: &Value, run: &str, expired_v4: bool) -> Option<Value> {
    let checkpoint = &evidence["read_checkpoint"];
    let v4 = checkpoint["data"]["version"] == 4;
    if expired_v4 && !v4 { return None; }
    let read = if v4 {
        inspect_completed_v4_task_read(checkpoint.clone(), run).ok()?
    } else {
        inspect_completed_task_read(checkpoint.clone(), run).ok()?
    };
    let RecoveryAction::ReuseReceipt { result } = &read.action else { return None };
    if v4 {
        verify_v4_receipt(evidence, &read, result)?;
    }
    verify_exchange(evidence, &read, result)?;
    let mut receipt = read_receipt(evidence, &read, result)?;
    if expired_v4 {
        receipt["first_call_id"] = evidence["first"]["physical_id"].clone();
        receipt["trace_result"] = trace_result(result.as_object()?);
    }
    Some(receipt)
}

fn verify_v4_receipt(evidence: &Value, read: &RecoveredEffect, result: &Value) -> Option<()> {
    let first = &evidence["first"];
    let [physical] = first["tool_calls"].as_array()?.as_slice() else { return None };
    if physical["id"] != read.tool_call_id || physical["type"] != "function" || physical["name"] != "task_get"
        || physical["arguments"].as_object() != Some(&read.arguments) || physical["status"] != "completed"
        || !exact_result(&physical["result"], result)
        || first["body"]["tool_choice"] == "none"
        || first["body"]["tools"].as_array()?.iter()
            .filter(|tool| tool["type"] == "function" && tool["name"] == "task_get").count() != 1
    {
        return None;
    }
    for (wire, owner) in [(&evidence["first_wire"], &first["physical_id"]), (&evidence["wire"], &evidence["call_id"])] {
        let headers = wire.as_array()?.first()?["headers"].as_object()?;
        let mut candidates = headers.iter().filter(|(key, _)| key.eq_ignore_ascii_case("x-galaris-llm-call-id"));
        if candidates.next()?.1 != owner || candidates.next().is_some() {
            return None;
        }
    }
    Some(())
}

pub(super) fn verify_terminal(evidence: &Value, run: &str) -> Option<Value> {
    let read = inspect_terminal_task_read(evidence["read_checkpoint"].clone(), run).ok()?;
    let RecoveryAction::ReuseReceipt { result } = &read.action else { return None };
    let [physical] = evidence["first"]["tool_calls"].as_array()?.as_slice() else { return None };
    if physical["id"] != read.tool_call_id || physical["type"] != "function" || physical["name"] != "task_get"
        || physical["arguments"].as_object() != Some(&read.arguments)
    { return None; }
    let [tool] = evidence["first"]["body"]["tools"].as_array()?.as_slice() else { return None };
    if tool["type"] != "function" || tool["name"] != "task_get" || evidence["first"]["body"]["tool_choice"] == "none" {
        return None;
    }
    verify_exchange(evidence, &read, result)?;
    // The historical native MCP result was a structured object. Keep only the
    // scalar trace fields the Python runtime actually retained. The localized
    // preview stays opaque in the original checkpoint, not a new projection.
    let object = result.as_object()?;
    let mut proof = read_receipt(evidence, &read, result)?;
    proof["trace_result"] = trace_result(object);
    proof["first_call_id"] = evidence["first"]["physical_id"].clone();
    Some(proof)
}

fn trace_result(object: &serde_json::Map<String, Value>) -> Value {
    // Narrow scalar projection used by the historic SDK display trace.
    const KEYS: &[&str] = &["uri", "source_uri", "operation", "state", "status", "outcome", "exit_code", "run_id"];
    let trace: serde_json::Map<String, Value> = KEYS.iter().filter_map(|key| {
        let value = object.get(*key)?;
        (!value.is_object() && !value.is_array()).then(|| ((*key).to_owned(), value.clone()))
    }).collect();
    if trace.is_empty() { Value::Null } else { Value::Object(trace) }
}

fn verify_exchange(evidence: &Value, read: &RecoveredEffect, result: &Value) -> Option<()> {
    if evidence["protocol"] != "responses" || evidence["first"]["upstream_id"].as_str() != read.provider_response_id.as_deref()
        || evidence["upstream_id"].as_str() == read.provider_response_id.as_deref()
        || !exact_input(&evidence["first"]["body"], &evidence["body"], read, result)
    {
        return None;
    }
    exact_wire(evidence, read)
}

pub(super) fn read_receipt(evidence: &Value, read: &RecoveredEffect, result: &Value) -> Option<Value> {
    read_receipt_from_exchange(&evidence["first"], read, result)
}

pub(super) fn read_receipt_from_exchange(first: &Value, read: &RecoveredEffect, result: &Value) -> Option<Value> {
    let parsed;
    let object = if let Some(text) = result.as_str() {
        parsed = serde_json::from_str::<Value>(text).ok()?;
        &parsed
    } else {
        result
    };
    Some(receipt(first, read, object["id"].as_str()?, object["resource_uri"].as_str()?))
}

fn receipt(first: &Value, read: &RecoveredEffect, id: &str, uri: &str) -> Value {
    json!({
        "operation_id": read.operation_id,
        "tool_call_id": read.tool_call_id,
        "arguments": read.arguments,
        "saved_id": id,
        "saved_uri": uri,
        "first_provider_response_id": read.provider_response_id,
        "first_usage": first["usage"],
        "first_cost": first["cost"],
    })
}

pub(super) struct DocumentReadProof {
    pub projection: Value,
    pub content: Vec<u8>,
    pub page_blocks: Option<Vec<u8>>,
}

pub(super) fn verify_document(evidence: &Value, run: &str, page: bool, terminal: bool) -> Option<DocumentReadProof> {
    let journal = evidence["read_checkpoint"].clone();
    let chat = evidence["protocol"] == "chat";
    let read = if chat {
        if terminal || evidence["provider_code"] != "mistral" { return None; }
        inspect_completed_chat_document_task_read(journal, run, page).ok()?
    } else if terminal {
        if page { return None; }
        inspect_terminal_document_task_read(journal, run).ok()?
    } else {
        inspect_completed_document_task_read(journal, run, page).ok()?
    };
    let RecoveryAction::ReuseReceipt { result } = &read.action else { return None };
    if chat {
        // The native File Share tool returned this exact serialized string.
        // Its counterpart in the second SDK POST must match byte for byte.
        result.as_str()?;
        super::task_read_chat::verify_exchange(evidence, &read)?;
    } else {
        let [stored] = evidence["first"]["tool_calls"].as_array()?.as_slice() else { return None };
        let first_body = &evidence["first"]["body"];
        let tools = first_body["tools"].as_array()?;
        let declarations = tools.iter()
            .filter(|tool| tool["type"] == "function" && tool["name"] == "file_read").count();
        if stored["id"] != read.tool_call_id || stored["type"] != "function" || stored["name"] != read.tool_name
            || stored["arguments"].as_object() != Some(&read.arguments) || declarations != 1 || first_body["tool_choice"] == "none"
            || (terminal && tools.len() != 1)
        {
            return None;
        }
        verify_exchange(evidence, &read, result)?;
    }
    let parsed;
    let object = if let Some(text) = result.as_str() {
        parsed = serde_json::from_str::<Value>(text).ok()?;
        &parsed
    } else { result };
    let uri = object["uri"].as_str()?;
    let revision = object["revision"].as_i64().filter(|value| (1..=i32::MAX as i64).contains(value))?;
    let html = object["content"].as_str()?;
    let blocks = object["blocks"].as_array()?;
    let (start, end, total) = (object["start"].as_u64()?, object["end"].as_u64()?, object["total"].as_u64()?);
    // Arguments have already been checked by the v5 reader. Missing options
    // use the original file_read defaults, not today's resource state.
    let offset = read.arguments.get("offset").and_then(Value::as_u64).unwrap_or(0);
    let max_chars = read.arguments.get("max_chars").and_then(Value::as_u64).unwrap_or(20_000);
    let next_offset = &object["next_offset"];
    let valid_next = if end < total {
        start < end && next_offset.as_u64() == Some(end)
    } else {
        next_offset.is_null()
    };
    if read.arguments.get("uri").and_then(Value::as_str) != Some(uri)
        || read.arguments.get("revision").is_some_and(|value| value.as_i64() != Some(revision))
        || !object["selector"].is_null() || !object["etag"].is_null()
        || object["encoding"] != "utf-8" || object["media_type"] != "text/html"
        || !matches!(object["indexing_status"].as_str(), Some("excluded" | "indexed" | "failed"))
        || object["content_profile"] != "document" || object["content_profile_version"] != 1
        || object["offset_unit"] != "block" || blocks.len() > 4096
        || start != offset.min(total) || end > total || total > i32::MAX as u64
        || end.checked_sub(start) != Some(blocks.len() as u64) || !valid_next
        || (!page && (blocks.is_empty() || end != total || html.is_empty()))
        || html.chars().count() as u64 > max_chars
        || object.as_object()?.keys().any(|key| !matches!(key.as_str(),
            "uri" | "start" | "end" | "total" | "next_offset" | "revision" | "encoding" | "media_type"
            | "content" | "content_profile" | "content_profile_version" | "offset_unit" | "blocks"
            | "selector" | "etag" | "indexing_status"
        ))
    {
        return None;
    }
    let mut remaining = html;
    let mut block_html = Vec::new();
    for (index, block) in blocks.iter().enumerate() {
        if block.as_object()?.len() != 2 || block["number"].as_u64() != Some(start + index as u64 + 1) {
            return None;
        }
        let body = block["html"].as_str().filter(|body| !body.is_empty())?;
        remaining = remaining.strip_prefix(body)?;
        if page {
            block_html.push(body);
        }
    }
    if !remaining.is_empty() {
        return None;
    }
    let mut projection = receipt(&evidence["first"], &read, uri.strip_prefix("document://")?, uri);
    projection["tool_name"] = json!("file_read");
    projection["document_revision"] = json!(revision);
    if terminal {
        // The native File Share adapter returned an exact serialized string.
        // Compare its real bounded display text, never a reconstructed JSON repr.
        projection["trace_preview"] = json!(result.as_str()?.chars().take(500).collect::<String>());
        projection["trace_result"] = trace_result(object.as_object()?);
        projection["first_call_id"] = evidence["first"]["physical_id"].clone();
    }
    let page_blocks = if page {
        projection["document_page"] = json!({"offset":offset, "max_chars":max_chars, "start":start, "end":end, "total":total});
        Some(serde_json::to_vec(&block_html).ok()?)
    } else {
        None
    };
    Some(DocumentReadProof { projection, content: html.as_bytes().to_vec(), page_blocks })
}
