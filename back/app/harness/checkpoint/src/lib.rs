//! Read persisted internal Task history and inspect checkpoints for a recovery handoff.
//!
//! The caller owns the Task lease and rechecks authorization before dispatch.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub mod policy;
pub mod repair;

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckpointError {
    UnsupportedEnvelope,
    UnsupportedVersion,
    WrongRun,
    InvalidHistory,
    UnsafeCheckpoint,
    UnmatchedToolCall,
    UnmatchedReceipt,
}

#[derive(Debug, Serialize)]
pub struct Recovery {
    pub history: Vec<Value>,
    pub effects: Vec<RecoveredEffect>,
}

#[derive(Debug, Serialize)]
pub struct RecoveredEffect {
    pub operation_id: String,
    pub tool_name: String,
    pub tool_call_id: String,
    pub provider_response_id: Option<String>,
    pub provider_item_id: Option<String>,
    pub arguments: Map<String, Value>,
    #[serde(flatten)]
    pub action: RecoveryAction,
}

#[derive(Debug, Serialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum RecoveryAction {
    ReuseReceipt { result: Value },
    CheckAuthorization { request_id: String },
}

#[derive(Deserialize)]
struct StoredData {
    effects: Vec<StoredEffect>,
}

#[derive(Deserialize)]
struct StoredEffect {
    operation_id: String,
    tool_name: String,
    tool_call_id: String,
    response_ref: String,
    arguments: Map<String, Value>,
    effect_policy: String,
    outcome: String,
    #[serde(flatten)]
    disposition: StoredDisposition,
}

#[derive(Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum StoredDisposition {
    Completed {
        result: Value,
    },
    WaitingForAuthorization {
        authorization_request_id: String,
    },
    #[serde(other)]
    Unsupported,
}

#[derive(Deserialize)]
struct ResponseReference(Option<String>, String, Option<String>);

impl ResponseReference {
    fn matches(&self, message: &Value) -> bool {
        if message["kind"] != "response"
            || message["run_id"].as_str() != self.0.as_deref()
            || message["provider_response_id"].as_str() != self.2.as_deref()
        {
            return false;
        }
        // Python's datetime.isoformat uses +00:00 where Pydantic serializes UTC as Z.
        let timestamp = message["timestamp"].as_str().unwrap_or_default();
        if let Some(utc) = timestamp.strip_suffix('Z') {
            self.1.strip_suffix("+00:00") == Some(utc)
        } else {
            self.1 == timestamp
        }
    }
}

fn validate_task_identity(
    envelope: &Value,
    expected_runtime_run_id: &str,
) -> Result<(), CheckpointError> {
    if envelope["schema_version"].as_u64() != Some(1) || envelope["driver_code"] != "internal" {
        return Err(CheckpointError::UnsupportedEnvelope);
    }
    if expected_runtime_run_id.is_empty()
        || envelope["runtime_run_id"].as_str() != Some(expected_runtime_run_id)
    {
        return Err(CheckpointError::WrongRun);
    }
    Ok(())
}

fn take_data(
    envelope: &mut Value,
    versions: std::ops::RangeInclusive<u64>,
) -> Result<Value, CheckpointError> {
    let data = envelope
        .get_mut("data")
        .ok_or(CheckpointError::UnsupportedVersion)?;
    if data["version"].as_u64().is_none_or(|version| !versions.contains(&version)) {
        return Err(CheckpointError::UnsupportedVersion);
    }
    Ok(data.take())
}

fn take_history(data: &mut Value) -> Result<Vec<Value>, CheckpointError> {
    let Some(history) = data.get_mut("message_history") else {
        return Err(CheckpointError::InvalidHistory);
    };
    let Value::Array(messages) = history.take() else {
        return Err(CheckpointError::InvalidHistory);
    };
    validate_history(&messages)?;
    Ok(messages)
}

fn validate_history(messages: &[Value]) -> Result<(), CheckpointError> {
    for message in messages {
        if !matches!(message["kind"].as_str(), Some("request" | "response"))
            || message["parts"].as_array().is_none_or(|parts| {
                parts
                    .iter()
                    .any(|part| part["part_kind"].as_str().is_none_or(str::is_empty))
            })
        {
            return Err(CheckpointError::InvalidHistory);
        }
    }
    Ok(())
}

/// Read history from a supported internal Task checkpoint without the original SDK.
///
/// The request/response and part envelopes must be recognizable. Part payloads are opaque:
/// provider state and media are preserved, not reinterpreted for another model. A successful
/// read does not prove that the run can resume, and returns no effect authority or journal.
pub fn read_task_history(
    mut envelope: Value,
    expected_runtime_run_id: &str,
) -> Result<Vec<Value>, CheckpointError> {
    validate_task_identity(&envelope, expected_runtime_run_id)?;
    take_history(&mut take_data(&mut envelope, 1..=5)?)
}

/// Interpret the version-five Python journal for a known run, without granting dispatch rights.
pub fn inspect_task_checkpoint(
    mut envelope: Value,
    expected_runtime_run_id: &str,
) -> Result<Recovery, CheckpointError> {
    validate_task_identity(&envelope, expected_runtime_run_id)?;
    if !matches!(
        envelope["status"].as_str(),
        Some("running" | "interrupted" | "waiting_for_authorization")
    ) {
        return Err(CheckpointError::UnsafeCheckpoint);
    }
    let mut data = take_data(&mut envelope, 5..=5)?;
    if data["resume_safe"].as_bool() != Some(true) {
        return Err(CheckpointError::UnsafeCheckpoint);
    }
    let history = take_history(&mut data).map_err(|_| CheckpointError::UnsafeCheckpoint)?;
    let stored: StoredData =
        serde_json::from_value(data).map_err(|_| CheckpointError::UnsafeCheckpoint)?;
    let mut operation_ids = std::collections::HashSet::new();
    for effect in &stored.effects {
        if effect.operation_id.is_empty() || !operation_ids.insert(effect.operation_id.as_str()) {
            return Err(CheckpointError::UnsafeCheckpoint);
        }
    }
    let effects = stored
        .effects
        .into_iter()
        .map(|effect| effect.recover(&history, "non_idempotent"))
        .collect::<Result<_, _>>()?;
    Ok(Recovery { history, effects })
}

impl StoredEffect {
    fn recover(self, history: &[Value], expected_policy: &str) -> Result<RecoveredEffect, CheckpointError> {
        if self.effect_policy != expected_policy
            || self.tool_call_id.is_empty()
            || self.tool_name.is_empty()
        {
            return Err(CheckpointError::UnsafeCheckpoint);
        }
        let reference: ResponseReference = serde_json::from_str(&self.response_ref)
            .map_err(|_| CheckpointError::UnmatchedToolCall)?;
        let mut responses = history
            .iter()
            .enumerate()
            .filter(|(_, message)| reference.matches(message));
        let (response_index, response) =
            responses.next().ok_or(CheckpointError::UnmatchedToolCall)?;
        if responses.next().is_some() {
            return Err(CheckpointError::UnmatchedToolCall);
        }
        let parts = response["parts"]
            .as_array()
            .ok_or(CheckpointError::UnmatchedToolCall)?;
        let mut calls = parts.iter().filter(|part| {
            part["part_kind"] == "tool-call" && part["tool_call_id"] == self.tool_call_id
        });
        let call = calls.next().ok_or(CheckpointError::UnmatchedToolCall)?;
        let arguments = match &call["args"] {
            Value::Object(args) => Some(args.clone()),
            Value::String(args) => serde_json::from_str(args).ok(),
            _ => None,
        };
        if calls.next().is_some()
            || call["tool_name"] != self.tool_name
            || arguments.as_ref() != Some(&self.arguments)
        {
            return Err(CheckpointError::UnmatchedToolCall);
        }

        let action = match self.disposition {
            StoredDisposition::Completed { result } if self.outcome == "returned" => {
                let mut returns = history[response_index + 1..]
                    .iter()
                    .take_while(|message| message["kind"] != "response")
                    .filter_map(|message| message["parts"].as_array())
                    .flatten()
                    .filter(|part| {
                        part["part_kind"] == "tool-return"
                            && part["tool_call_id"] == self.tool_call_id
                            && part["tool_name"] == self.tool_name
                    });
                let recorded = returns.next().and_then(|part| part.get("content"));
                if recorded != Some(&result) || returns.next().is_some() {
                    return Err(CheckpointError::UnmatchedReceipt);
                }
                RecoveryAction::ReuseReceipt { result }
            }
            StoredDisposition::WaitingForAuthorization {
                authorization_request_id,
            } if self.outcome == "rejected" && !authorization_request_id.is_empty() => {
                RecoveryAction::CheckAuthorization {
                    request_id: authorization_request_id,
                }
            }
            _ => return Err(CheckpointError::UnsafeCheckpoint),
        };
        Ok(RecoveredEffect {
            operation_id: self.operation_id,
            tool_name: self.tool_name,
            tool_call_id: self.tool_call_id,
            provider_response_id: reference.2,
            provider_item_id: call["id"].as_str().map(str::to_owned),
            arguments: self.arguments,
            action,
        })
    }
}

/// Bind the one supported historical read to its original adjacent return.
/// The legacy SDK did not issue a separate MCP dispatch ACK for reads.
/// This proof alone permits neither delivery nor inference.
pub fn inspect_completed_task_read(
    envelope: Value, expected_runtime_run_id: &str,
) -> Result<RecoveredEffect, CheckpointError> {
    inspect_legacy_task_read(envelope, expected_runtime_run_id, true, None, false)
}

/// Inspect the same adjacent receipt after the SDK saved its terminal
/// result. finish_run leaves the original tool journal untouched.
pub fn inspect_terminal_task_read(
    envelope: Value, expected_runtime_run_id: &str,
) -> Result<RecoveredEffect, CheckpointError> {
    inspect_legacy_task_read(envelope, expected_runtime_run_id, true, None, true)
}

/// Chat Completions records a response and a call ID, but no Responses item
/// ID. The caller must prove this exact protocol in the durable provider log.
pub fn inspect_completed_chat_task_read(
    envelope: Value, expected_runtime_run_id: &str,
) -> Result<RecoveredEffect, CheckpointError> {
    inspect_legacy_task_read(envelope, expected_runtime_run_id, false, None, false)
}

/// Match two completed local reads in their original provider call order.
/// A sequential pair has one exact read and return per provider response.
pub fn inspect_completed_chat_task_read_pair(
    mut envelope: Value,
    expected_runtime_run_id: &str,
    sequential: bool,
) -> Result<[RecoveredEffect; 2], CheckpointError> {
    validate_task_identity(&envelope, expected_runtime_run_id)?;
    if !matches!(envelope["status"].as_str(), Some("running" | "interrupted")) {
        return Err(CheckpointError::UnsafeCheckpoint);
    }
    let mut data = take_data(&mut envelope, 5..=5)?;
    if data["execution_strategy"] != "direct" || data["resume_safe"] != true
        || data["waiting_for_children"] == true || data["amendment_resume"] == true
    {
        return Err(CheckpointError::UnsafeCheckpoint);
    }
    let history = take_history(&mut data)?;
    fn parts<'a>(message: &'a Value, kind: &str) -> Result<&'a [Value], CheckpointError> {
        if message["kind"] != kind {
            return Err(CheckpointError::InvalidHistory);
        }
        message["parts"].as_array().map(Vec::as_slice).ok_or(CheckpointError::InvalidHistory)
    }
    fn single<'a>(message: &'a Value, kind: &str) -> Result<&'a Value, CheckpointError> {
        match parts(message, kind)? {
            [part] => Ok(part),
            _ => Err(CheckpointError::InvalidHistory),
        }
    }
    let (prompts, calls, returns) = match (sequential, history.as_slice()) {
        (false, [prompts @ .., response, returned]) => {
            let [left, right] = parts(response, "response")? else { return Err(CheckpointError::InvalidHistory) };
            let [left_result, right_result] = parts(returned, "request")? else { return Err(CheckpointError::InvalidHistory) };
            (prompts, [left, right], [left_result, right_result])
        }
        (true, [prompts @ .., left, left_result, right, right_result]) => (
            prompts, [single(left, "response")?, single(right, "response")?],
            [single(left_result, "request")?, single(right_result, "request")?],
        ),
        _ => return Err(CheckpointError::InvalidHistory),
    };
    if !plain_legacy_read_prompts(prompts) { return Err(CheckpointError::InvalidHistory); }
    let Some([first_effect, second_effect]) = data["effects"].as_array().map(Vec::as_slice) else {
        return Err(CheckpointError::InvalidHistory);
    };
    let effects = [first_effect, second_effect];
    let recover = |index: usize| -> Result<RecoveredEffect, CheckpointError> {
        let (call, returned, effect) = (calls[index], returns[index], effects[index]);
        let target = effect["arguments"].as_object().filter(|args| args.len() == 1)
            .and_then(|args| args.get("task_id")).and_then(Value::as_str)
            .and_then(|uri| uri.strip_prefix("galaris://task/"))
            .filter(|id| policy::canonical_uuid(id))
            .ok_or(CheckpointError::UnsafeCheckpoint)?;
        let call_id = call["tool_call_id"].as_str().filter(|id| !id.is_empty())
            .ok_or(CheckpointError::UnmatchedToolCall)?;
        if call["part_kind"] != "tool-call" || call["tool_name"] != "task_get"
            || !call["id"].is_null() || !call["provider_name"].is_null() || !call["provider_details"].is_null()
            || returned["part_kind"] != "tool-return" || returned["tool_name"] != "task_get"
            || returned["tool_call_id"] != call_id || returned["outcome"] != "success"
            || !returned["metadata"].is_null() || !returned["retry"].is_null()
            || effect["tool_name"] != "task_get" || effect["tool_call_id"] != call_id || effect["policy_version"] != 5
            || effect["concurrency_policy"] != "safe" || effect["id"] != effect["operation_id"]
            || effect["id"].as_str().is_none_or(|id| !policy::canonical_uuid(id))
            || ["mcp_receipt", "mcp_dispatch_attempt", "native_document_creation", "authorization_continuation"]
                .iter().any(|key| !effect[*key].is_null())
        {
            return Err(CheckpointError::UnsafeCheckpoint);
        }
        let stored: StoredEffect = serde_json::from_value(effect.clone()).map_err(|_| CheckpointError::UnsafeCheckpoint)?;
        let read = stored.recover(&history, "read")?;
        let RecoveryAction::ReuseReceipt { result } = &read.action else {
            return Err(CheckpointError::UnmatchedReceipt);
        };
        let uri = &effect["arguments"]["task_id"];
        if !result.is_object() || result["id"] != target || &result["resource_uri"] != uri
            || read.provider_response_id.as_deref().is_none_or(str::is_empty) || read.provider_item_id.is_some()
        {
            return Err(CheckpointError::UnmatchedReceipt);
        }
        Ok(read)
    };
    let (first, second) = (recover(0)?, recover(1)?);
    if first.operation_id == second.operation_id || first.tool_call_id == second.tool_call_id
        || (first.provider_response_id != second.provider_response_id) != sequential || first.arguments == second.arguments
    {
        return Err(CheckpointError::UnmatchedReceipt);
    }
    Ok([first, second])
}

/// Match the original SDK's Chat thinking part preceding one Task read.
/// The caller must bind its bytes to both provider requests and the receipt.
pub fn inspect_completed_reasoning_chat_task_read(
    envelope: Value,
    expected_runtime_run_id: &str,
) -> Result<(RecoveredEffect, String), CheckpointError> {
    let (effect, reasoning) =
        inspect_legacy_task_read_evidence(envelope, expected_runtime_run_id, false, None, false, true, 5)?;
    Ok((effect, reasoning.ok_or(CheckpointError::InvalidHistory)?))
}

/// Bind the v4 direct, single Task read to the original adjacent SDK return.
/// The caller must separately prove both physical OpenAI Responses exchanges.
pub fn inspect_completed_v4_task_read(
    envelope: Value, expected_runtime_run_id: &str,
) -> Result<RecoveredEffect, CheckpointError> {
    inspect_legacy_task_read_evidence(envelope, expected_runtime_run_id, true, None, false, false, 4)
        .map(|(effect, _)| effect)
}

/// Bind a canonical whole-Document `file_read` to its original adjacent return.
/// The caller still proves both provider exchanges and live revision access.
pub fn inspect_completed_document_task_read(
    envelope: Value, expected_runtime_run_id: &str, page: bool,
) -> Result<RecoveredEffect, CheckpointError> {
    inspect_legacy_task_read(envelope, expected_runtime_run_id, true, Some(page), false)
}

/// Match a whole Document or explicit page read in old Chat history, where
/// the SDK stores the provider call ID but has no Responses item ID.
pub fn inspect_completed_chat_document_task_read(
    envelope: Value,
    expected_runtime_run_id: &str,
    page: bool,
) -> Result<RecoveredEffect, CheckpointError> {
    inspect_legacy_task_read(envelope, expected_runtime_run_id, false, Some(page), false)
}

/// Inspect only a complete text file_read in an already terminal SDK run.
/// Pagination and other formats keep their own historical readers.
pub fn inspect_terminal_document_task_read(
    envelope: Value, expected_runtime_run_id: &str,
) -> Result<RecoveredEffect, CheckpointError> {
    inspect_legacy_task_read(envelope, expected_runtime_run_id, true, Some(false), true)
}

fn inspect_legacy_task_read(
    envelope: Value, expected_runtime_run_id: &str,
    responses: bool, document_page: Option<bool>, terminal: bool,
) -> Result<RecoveredEffect, CheckpointError> {
    inspect_legacy_task_read_evidence(envelope, expected_runtime_run_id, responses, document_page, terminal, false, 5)
        .map(|(effect, _)| effect)
}

fn plain_legacy_read_prompts(prompts: &[Value]) -> bool {
    !prompts.is_empty() && prompts.iter().all(|message| {
        message["kind"] == "request" && message["parts"].as_array().is_some_and(|parts| {
            parts.iter().all(|part| matches!(part["part_kind"].as_str(), Some("system-prompt" | "user-prompt"))
                && part["content"].is_string())
        })
    })
}

fn inspect_legacy_task_read_evidence(
    mut envelope: Value, expected_runtime_run_id: &str,
    responses: bool, document_page: Option<bool>, terminal: bool, with_reasoning: bool, version: u64,
) -> Result<(RecoveredEffect, Option<String>), CheckpointError> {
    validate_task_identity(&envelope, expected_runtime_run_id)?;
    if !(if terminal {
        envelope["status"] == "completed"
    } else {
        matches!(envelope["status"].as_str(), Some("running" | "interrupted"))
    }) {
        return Err(CheckpointError::UnsafeCheckpoint);
    }
    let mut data = take_data(&mut envelope, version..=version)?;
    if data["resume_safe"] != true || data["waiting_for_children"] == true || data["amendment_resume"] == true {
        return Err(CheckpointError::UnsafeCheckpoint);
    }
    if version == 4 && (data["execution_strategy"] != "direct" || data["resume_reconcilable"] != false
        || !data["waiting_for_children"].is_null())
    {
        return Err(CheckpointError::UnsafeCheckpoint);
    }
    let history = take_history(&mut data)?;
    let (tail, leading) = history.split_last().ok_or(CheckpointError::InvalidHistory)?;
    let (call_response, prompts) = leading.split_last().ok_or(CheckpointError::InvalidHistory)?;
    let parts = call_response["parts"].as_array().ok_or(CheckpointError::InvalidHistory)?;
    let (call_part, reasoning) = match (parts.as_slice(), with_reasoning) {
        ([call], false) => (call, None),
        ([thinking, call], true) => {
            let content = thinking["content"].as_str().filter(|text| !text.trim().is_empty() && text.len() <= 65536)
                .ok_or(CheckpointError::InvalidHistory)?;
            if thinking["part_kind"] != "thinking" || thinking["id"] != "reasoning_content"
                || thinking["provider_name"] != "galaris"
                || !thinking["signature"].is_null() || !thinking["provider_details"].is_null()
                || thinking.as_object().is_none_or(|fields| fields.keys().any(|key| !matches!(
                    key.as_str(), "part_kind" | "id" | "content" | "provider_name" | "signature" | "provider_details"
                )))
            {
                return Err(CheckpointError::InvalidHistory);
            }
            (call, Some(content.to_owned()))
        }
        _ => return Err(CheckpointError::InvalidHistory),
    };
    let only = |item: &Value, message_kind: &str, part_kind: &str| {
        item["kind"] == message_kind && item["parts"].as_array().is_some_and(|parts| {
            parts.len() == 1 && parts[0]["part_kind"] == part_kind
        })
    };
    if !plain_legacy_read_prompts(prompts) || call_response["kind"] != "response" || call_part["part_kind"] != "tool-call"
        || !only(tail, "request", "tool-return")
    {
        return Err(CheckpointError::InvalidHistory);
    }
    if !responses && !call_part["id"].is_null() {
        return Err(CheckpointError::UnmatchedToolCall);
    }
    let [effect] = data["effects"].as_array().map(Vec::as_slice)
        .ok_or(CheckpointError::UnsafeCheckpoint)? else {
        return Err(CheckpointError::UnsafeCheckpoint);
    };
    if effect["tool_name"] != (if document_page.is_some() { "file_read" } else { "task_get" }) || effect["policy_version"] != version
        || effect["concurrency_policy"] != "safe"
        || effect["id"] != effect["operation_id"] || effect["id"].as_str().is_none_or(str::is_empty)
        || !effect["mcp_receipt"].is_null() || !effect["mcp_dispatch_attempt"].is_null()
        || effect["arguments"].as_object().is_none_or(|args| {
            if let Some(page) = document_page {
                args.get("uri").and_then(Value::as_str).and_then(|uri| uri.strip_prefix("document://"))
                    .is_none_or(|id| !policy::canonical_uuid(id))
                    || page != (args.contains_key("offset") || args.contains_key("max_chars"))
                    || args.iter().any(|(key, value)| match key.as_str() {
                        "uri" => false,
                        "revision" => value.as_i64().is_none_or(|value| !(1..=i32::MAX as i64).contains(&value)),
                        "offset" => value.as_i64().is_none_or(|value| !(0..=i32::MAX as i64).contains(&value)),
                        "max_chars" => value.as_i64().is_none_or(|value| !(1..=20_000).contains(&value)),
                        _ => true,
                    })
            } else {
                args.len() != 1 || args.get("task_id").and_then(Value::as_str).is_none_or(str::is_empty)
            }
        })
        || tail["parts"][0]["outcome"].as_str().is_some_and(|outcome| outcome != "success")
        || (version == 4 && (effect["operation_id"].as_str().is_none_or(|id| !policy::canonical_uuid(id))
            || effect["arguments"]["task_id"].as_str().and_then(|uri| uri.strip_prefix("galaris://task/"))
                .is_none_or(|id| !policy::canonical_uuid(id))
            || !effect["recovery_scope"].is_null() || tail["parts"][0]["outcome"] != "success"))
    {
        return Err(CheckpointError::UnsafeCheckpoint);
    }
    let stored: StoredEffect = serde_json::from_value(effect.clone()).map_err(|_| CheckpointError::UnsafeCheckpoint)?;
    let mut read = stored.recover(&history, "read")?;
    // Older Responses SDK builds stored both IDs as "call_id|item_id".
    // Match that exact format without rewriting the retained SDK journal.
    if let Some((call, item)) = read.tool_call_id.split_once('|') {
        if !responses || call.is_empty() || item.is_empty() || item.contains('|')
            || read.provider_item_id.as_deref().is_some_and(|id| id != item)
        {
            return Err(CheckpointError::UnmatchedToolCall);
        }
        read.provider_item_id = Some(item.to_owned());
        read.tool_call_id = call.to_owned();
    }
    let valid_item = if responses {
        read.provider_item_id.as_deref().is_some_and(|item| !item.is_empty())
    } else {
        read.provider_item_id.is_none()
    };
    if !matches!(&read.action, RecoveryAction::ReuseReceipt { .. })
        || read.provider_response_id.as_deref().is_none_or(str::is_empty) || !valid_item
    {
        return Err(CheckpointError::UnmatchedReceipt);
    }
    Ok((read, reasoning))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const RUN: &str = "synthetic-run";

    fn archive(history: Value) -> Value {
        json!({
            "schema_version": 1,
            "driver_code": "internal",
            "runtime_run_id": RUN,
            "status": "completed",
            "data": {
                "version": 5,
                "resume_safe": false,
                "message_history": history,
                "effects": [{"status": "outcome_unknown"}],
            },
        })
    }

    #[test]
    fn reads_archived_media_opaque_parts_and_call_ids_without_interpreting_effects() {
        let history = json!([
            {"kind": "request", "parts": [{"part_kind": "user-prompt", "content": [
                {"kind": "image-url", "url": "https://example.invalid/synthetic.png"},
                {"kind": "binary", "media_type": "image/png", "data": "c3ludGhldGlj"},
            ]}]},
            {"kind": "response", "provider_response_id": "resp-1", "parts": [
                {"part_kind": "thinking", "id": "rs-1", "signature": "opaque+/=",
                 "provider_details": {"state": [null, "été", 17]}},
                {"part_kind": "tool-call", "tool_name": "sample_write", "tool_call_id": "call-1",
                 "args": "{\"x\": 1}", "id": "fc-1"},
            ]},
            {"kind": "request", "parts": [{"part_kind": "tool-return", "tool_name": "sample_write",
             "tool_call_id": "call-1", "content": {"success": true, "value": "été"}}]},
            {"kind": "response", "provider_response_id": "resp-2", "parts": [
                {"part_kind": "provider-defined", "encrypted_payload": "opaque-2"},
                {"part_kind": "tool-call", "tool_name": "sample_write", "tool_call_id": "call-1",
                 "args": {"x": 2}, "id": "fc-2"},
            ]},
        ]);
        let checkpoint = archive(history.clone());

        let restored = read_task_history(checkpoint.clone(), RUN).unwrap();
        assert_eq!(json!(restored), history);
        assert_eq!(
            inspect_task_checkpoint(checkpoint, RUN).unwrap_err(),
            CheckpointError::UnsafeCheckpoint,
        );
    }

    #[test]
    fn rejects_another_run_unknown_formats_and_malformed_history() {
        let checkpoint = archive(json!([]));
        assert!(read_task_history(checkpoint.clone(), RUN).unwrap().is_empty());
        for expected_run in ["another-run", ""] {
            assert_eq!(
                read_task_history(checkpoint.clone(), expected_run),
                Err(CheckpointError::WrongRun),
            );
        }

        for (field, value) in [
            ("schema_version", json!(2)),
            ("driver_code", json!("claude")),
        ] {
            let mut other = checkpoint.clone();
            other[field] = value;
            assert_eq!(
                read_task_history(other, RUN),
                Err(CheckpointError::UnsupportedEnvelope),
            );
        }
        for version in [json!(0), json!(6), json!("5")] {
            let mut other = checkpoint.clone();
            other["data"]["version"] = version;
            assert_eq!(
                read_task_history(other, RUN),
                Err(CheckpointError::UnsupportedVersion),
            );
        }

        for version in 1..=4 {
            let mut older = checkpoint.clone();
            older["data"]["version"] = json!(version);
            assert!(read_task_history(older, RUN).unwrap().is_empty());
        }

        for history in [
            Value::Null,
            json!([{"kind": "unknown", "parts": []}]),
            json!([{"kind": "request", "parts": {}}]),
            json!([{"kind": "response", "parts": [{"part_kind": ""}]}]),
        ] {
            assert_eq!(
                read_task_history(archive(history), RUN),
                Err(CheckpointError::InvalidHistory),
            );
        }
    }
}
