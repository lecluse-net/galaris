//! Repair historical internal journals without reconstructing provider messages.
//!
//! These edits record existing evidence. They never authorize a tool call.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, FixedOffset};
use serde::Serialize;
use serde_json::{Value, json};

use super::{CheckpointError, ResponseReference, take_history, validate_history};

const INTERRUPTED_CALL: &str =
    "No result was recorded. Call this tool again if still needed.";

type ToolKey<'a> = (&'a str, &'a str);
type Timestamp = DateTime<FixedOffset>;
type ResponseKey<'a> = (Option<&'a str>, Timestamp, Option<&'a str>);

#[derive(Serialize)]
struct Rejection {
    effect_index: usize,
    error: String,
}

fn tool_key(part: &Value) -> Option<ToolKey<'_>> {
    let name = part["tool_name"].as_str().filter(|name| !name.is_empty())?;
    let id = part["tool_call_id"].as_str().filter(|id| !id.is_empty())?;
    Some((name, id))
}

fn timestamp(value: &Value) -> Option<Timestamp> {
    DateTime::parse_from_rfc3339(value.as_str()?).ok()
}

fn parts(message: &Value) -> &[Value] {
    message["parts"].as_array().map_or(&[], Vec::as_slice)
}

fn is_interruption(part: &Value) -> bool {
    part["part_kind"] == "tool-return"
        && matches!(
            part["content"]["status"].as_str(),
            Some("interrupted" | "not_dispatched")
        )
}

fn is_return(part: &Value) -> bool {
    matches!(
        part["part_kind"].as_str(),
        Some("tool-return" | "retry-prompt")
    )
}

fn returned_part((name, id): ToolKey<'_>, content: &Value, rejected: bool) -> Value {
    let mut part = json!({
        "part_kind": "tool-return", "tool_name": name, "tool_call_id": id, "content": content,
    });
    if rejected {
        part["outcome"] = json!("retried");
    }
    part
}

fn validation_errors(content: &Value) -> bool {
    // Plain text, an arbitrary JSON list and an empty list do not prove the
    // validation failure that occurred before tool dispatch.
    content.as_array().is_some_and(|errors| {
        !errors.is_empty()
            && errors.iter().all(|error| {
                error["type"].as_str().is_some_and(|value| !value.is_empty())
                    && error["msg"].as_str().is_some_and(|value| !value.is_empty())
                    && error["loc"].as_array().is_some_and(|location| {
                        location
                            .iter()
                            .all(|piece| piece.is_string() || piece.as_i64().is_some())
                    })
            })
    })
}

struct Calls<'a> {
    by_turn: HashMap<ResponseKey<'a>, Vec<usize>>,
    by_tool: HashMap<ToolKey<'a>, Vec<(usize, &'a Value)>>,
    history: &'a [Value],
}

impl<'a> Calls<'a> {
    fn new(history: &'a [Value]) -> Result<Self, CheckpointError> {
        let mut calls = Self {
            by_turn: HashMap::new(),
            by_tool: HashMap::new(),
            history,
        };
        for (index, message) in history.iter().enumerate() {
            if message["kind"] != "response" {
                continue;
            }
            if let Some(time) = timestamp(&message["timestamp"]) {
                let key = (
                    message["run_id"].as_str(),
                    time,
                    message["provider_response_id"].as_str(),
                );
                calls.by_turn.entry(key).or_default().push(index);
            }
            let mut ids = HashSet::new();
            for part in parts(message)
                .iter()
                .filter(|part| part["part_kind"] == "tool-call")
            {
                let key = tool_key(part).ok_or(CheckpointError::InvalidHistory)?;
                if !ids.insert(key.1) {
                    return Err(CheckpointError::UnmatchedToolCall);
                }
                calls.by_tool.entry(key).or_default().push((index, part));
            }
        }
        Ok(calls)
    }

    fn bound_response(&self, effect: &Value) -> Option<usize> {
        let calls = self.by_tool.get(&tool_key(effect)?)?;
        let examines_arguments = effect.get("arguments").is_some();
        let arguments_match = |part: &Value| {
            !examines_arguments || match &part["args"] {
                Value::Object(_) => part["args"] == effect["arguments"],
                Value::String(args) => serde_json::from_str::<Value>(args)
                    .is_ok_and(|args| args.is_object() && args == effect["arguments"]),
                _ => false,
            }
        };
        if !effect["response_ref"].is_null() {
            let ResponseReference(run, time, provider) =
                serde_json::from_str(effect["response_ref"].as_str()?).ok()?;
            let time = DateTime::parse_from_rfc3339(&time).ok()?;
            let [index] = self.by_turn.get(&(run.as_deref(), time, provider.as_deref()))?.as_slice()
            else {
                return None;
            };
            return calls.iter().any(|(call_index, part)| {
                call_index == index && arguments_match(part)
            }).then_some(*index);
        }
        let mut matches = calls.iter().filter(|(_, part)| arguments_match(part));
        if effect["started_at"].is_null() {
            let (index, _) = matches.next()?;
            return matches.next().is_none().then_some(*index);
        }
        // The pre-response-ref format used the latest matching turn before
        // the start time. Missing or tied times cannot distinguish reused IDs.
        let started = timestamp(&effect["started_at"])?;
        let mut latest: Option<(usize, Timestamp)> = None;
        let mut tied = false;
        for (index, _) in matches {
            let time = timestamp(&self.history[*index]["timestamp"])?;
            if time <= started {
                match latest {
                    Some((_, known)) if known == time => tied = true,
                    Some((_, known)) if known > time => {}
                    _ => {
                        latest = Some((*index, time));
                        tied = false;
                    }
                }
            }
        }
        if tied { None } else { latest.map(|(index, _)| index) }
    }
}

fn recover_rejections(history: &[Value], effects: &[Value]) -> Result<Vec<Rejection>, CheckpointError> {
    let calls = Calls::new(history)?;
    let responses: Vec<_> = effects.iter().map(|effect| calls.bound_response(effect)).collect();
    let mut bindings = HashMap::new();
    for (response, effect) in responses.iter().zip(effects) {
        if let (Some(response), Some(key)) = (response, tool_key(effect)) {
            *bindings.entry((*response, key)).or_insert(0_u32) += 1;
        }
    }
    let mut rejections = Vec::new();
    for (effect_index, (effect, response)) in effects.iter().zip(responses).enumerate() {
        if !matches!(effect["status"].as_str(), Some("started" | "outcome_unknown"))
            || !effect["arguments"].is_object()
            || (effect["response_ref"].is_null() && effect["started_at"].is_null())
        {
            continue;
        }
        let (Some(response), Some(key)) = (response, tool_key(effect)) else { continue; };
        if bindings.get(&(response, key)) != Some(&1) {
            continue;
        }
        let Some(following) = history.get(response + 1)
            .filter(|message| message["kind"] == "request")
        else {
            continue;
        };
        let mut receipts = parts(following)
            .iter()
            .filter(|part| is_return(part) && tool_key(part) == Some(key));
        let Some(failure) = receipts.next() else {
            continue;
        };
        if receipts.next().is_none()
            && (failure["part_kind"] == "retry-prompt" || failure["outcome"] == "retried")
            && validation_errors(&failure["content"])
        {
            rejections.push(Rejection { effect_index, error: failure["content"].to_string() });
        }
    }
    Ok(rejections)
}

/// Check the same proof at scheduler admission as at the eventual repair.
/// A positive verdict is only permission to reconcile the old journal.
pub(crate) fn proves_rejections(data: &Value, effects: &[Value], blocking: &[usize]) -> bool {
    let Some(history) = data["message_history"].as_array() else { return false; };
    if validate_history(history).is_err() {
        return false;
    }
    let Ok(rejections) = recover_rejections(history, effects) else { return false; };
    let repaired: HashSet<_> = rejections.into_iter().map(|entry| entry.effect_index).collect();
    blocking.iter().all(|index| repaired.contains(index))
}

fn replace_returns(history: &mut Vec<Value>, index: usize, replacements: Vec<Value>) {
    if replacements.is_empty() {
        return;
    }
    if let Some(following) = history.get_mut(index + 1).filter(|item| item["kind"] == "request") {
        let parts = following["parts"].as_array_mut().expect("validated history");
        let keys: HashSet<_> = replacements.iter().filter_map(tool_key).collect();
        parts.retain(|part| !(is_return(part) && tool_key(part).is_some_and(|key| keys.contains(&key))));
        parts.extend(replacements);
    } else {
        history.insert(index + 1, json!({"kind": "request", "parts": replacements}));
    }
}

fn close_unanswered(
    history: &mut Vec<Value>,
    effects: &[Value],
) -> Result<bool, CheckpointError> {
    let index = Calls::new(history)?;
    let mut by_response = HashMap::new();
    let mut unmatched = HashSet::new();
    let mut ambiguous = HashSet::new();
    for effect in effects {
        let Some(key) = tool_key(effect) else {
            continue;
        };
        if let Some(response) = index.bound_response(effect) {
            if by_response.insert((response, key), effect).is_some() {
                ambiguous.insert((response, key));
            }
        } else {
            unmatched.insert(key);
        }
    }
    let mut changed = false;
    let mut inserted = 0;
    let mut scan = 0;
    while scan < history.len() {
        let response = scan;
        scan += 1;
        if history[response]["kind"] != "response" {
            continue;
        }
        let keys: Vec<_> = parts(&history[response])
            .iter()
            .filter(|part| part["part_kind"] == "tool-call")
            .filter_map(tool_key)
            .map(|(name, id)| (name.to_owned(), id.to_owned()))
            .collect();
        let following = history.get_mut(scan).filter(|message| message["kind"] == "request");
        let has_request = following.is_some();
        let mut replacements = Vec::new();
        let mut answered = HashMap::new();
        if let Some(request) = following {
            let parts = request["parts"].as_array_mut().expect("validated history");
            let length = parts.len();
            // A legacy writer sometimes put a synthetic interruption beside
            // an earlier turn when the provider reused the call ID.
            parts.retain(|part| !is_interruption(part) || tool_key(part).is_some_and(|key| {
                keys.iter().any(|(name, id)| (name.as_str(), id.as_str()) == key)
            }));
            changed |= parts.len() != length;
            for part in parts.iter().filter(|part| is_return(part)) {
                if let Some(key) = tool_key(part) {
                    *answered.entry(key).or_insert(false) |= !is_interruption(part);
                }
            }
        }
        for (name, id) in &keys {
            let key = (name.as_str(), id.as_str());
            let binding = (response - inserted, key);
            let effect = by_response.get(&binding).copied();
            let state = effect.and_then(|effect| effect["status"].as_str());
            if answered.get(&key) == Some(&true) {
                continue;
            }
            if ambiguous.contains(&binding) {
                return Err(CheckpointError::UnmatchedToolCall);
            }
            if state == Some("waiting_for_authorization") {
                continue;
            }
            let recorded = match state {
                Some("completed" | "error_reported" | "not_dispatched") => {
                    Some((effect.and_then(|value| value.get("result")), false))
                }
                Some("failed") => Some((effect.and_then(|value| value.get("error")), true)),
                _ => None,
            };
            if let Some((receipt, rejected)) = recorded {
                let receipt = receipt.ok_or(CheckpointError::UnmatchedReceipt)?;
                replacements.push(returned_part(key, receipt, rejected));
            } else if !answered.contains_key(&key) {
                // A missing binding cannot turn a recorded operation into a
                // "not started" hint. The host must reconcile or block first.
                if unmatched.contains(&key) || matches!(state, Some("started" | "outcome_unknown")) {
                    return Err(CheckpointError::UnmatchedToolCall);
                }
                replacements.push(returned_part(
                    key,
                    &json!({"status": "interrupted", "retryable": true, "instruction": INTERRUPTED_CALL}),
                    false,
                ));
            }
        }
        if !replacements.is_empty() {
            changed = true;
            replace_returns(history, response, replacements);
            if !has_request {
                inserted += 1;
            }
        }
    }
    Ok(changed)
}

/// Run a single repair phase. The caller checks operation identity and the
/// current Task lease separately before any subsequent continuation.
pub fn apply(operation: &str, mut data: Value) -> Result<Value, CheckpointError> {
    let mut history = take_history(&mut data)?;
    let effects = data["effects"].as_array().ok_or(CheckpointError::UnsafeCheckpoint)?;
    match operation {
        "rejections" => Ok(json!({"rejections": recover_rejections(&history, effects)?})),
        "close" => {
            let changed = close_unanswered(&mut history, effects)?;
            Ok(if changed { json!({"history": history}) } else { json!({}) })
        }
        "replace" => {
            let replacement = data.get("replacement").ok_or(CheckpointError::UnmatchedReceipt)?;
            if replacement["part_kind"] != "tool-return" || tool_key(replacement).is_none() {
                return Err(CheckpointError::UnmatchedReceipt);
            }
            let mut history_index = None;
            if let [effect] = effects.as_slice()
                && tool_key(replacement) == tool_key(effect)
            {
                history_index = Calls::new(&history)?.bound_response(effect);
            }
            let Some(index) = history_index else { return Ok(json!({})); };
            replace_returns(&mut history, index, vec![replacement.clone()]);
            Ok(json!({"history": history}))
        }
        _ => Err(CheckpointError::UnsupportedEnvelope),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn response(time: &str, provider: &str, name: &str, args: Value) -> Value {
        json!({
            "kind": "response", "run_id": "synthetic-run", "timestamp": time,
            "provider_response_id": provider, "metadata": {"keep": [null, 8]},
            "parts": [
                {"part_kind": "thinking", "signature": "opaque+signature="},
                {"part_kind": "provider-defined", "opaque": {"bytes": "AB+/"}},
                {"part_kind": "tool-call", "tool_name": name, "tool_call_id": "reused", "args": args},
            ],
        })
    }

    const FIRST: &str = "2026-01-02T03:04:05.001Z";
    const SECOND: &str = "2026-01-02T03:04:06Z";

    fn rejection(kind: &str, name: &str, content: Value) -> Value {
        json!({
            "kind": "request", "parts": [
                {"part_kind": kind, "tool_name": name, "tool_call_id": "reused",
                 "outcome": "retried", "content": content},
            ]
        })
    }

    fn validation_error() -> Value {
        json!([{"type": "missing", "loc": ["name"], "msg": "required", "input": {}}])
    }

    #[test]
    fn identifies_validation_rejections_only_for_a_single_exact_response_and_call() {
        let first = response(FIRST, "first", "write", json!("{}"));
        let second = response(SECOND, "second", "write", json!({"name": "new"}));
        let unknown = json!({
            "status": "outcome_unknown", "tool_name": "write", "tool_call_id": "reused",
            "arguments": {}, "response_ref": "[\"synthetic-run\",\"2026-01-02T03:04:05.001000+00:00\",\"first\"]"
        });
        for kind in ["tool-return", "retry-prompt"] {
            let receipt = rejection(kind, "write", validation_error());
            let journal = json!({
                "message_history": [first, receipt, second],
                "effects": [
                    unknown,
                    {"status": "started", "tool_name": "write", "tool_call_id": "reused",
                     "started_at": "2026-01-02T03:04:06.200+00:00", "arguments": {"name": "new"}},
                ],
            });
            let got = apply("rejections", journal).unwrap();
            assert_eq!(got["rejections"].as_array().unwrap().len(), 1);
            assert_eq!(got["rejections"][0]["effect_index"], 0);
            assert!(got["rejections"][0]["error"].as_str().unwrap().contains("required"));
        }
        for content in [json!("network error"), json!(["network error"]), json!([])] {
            let journal = json!({
                "message_history": [first, rejection("tool-return", "write", content)],
                "effects": [unknown],
            });
            assert_eq!(apply("rejections", journal).unwrap(), json!({"rejections": []}));
        }
        // A provider can reuse IDs (even with identical arguments). Without the
        // start time or response reference there is no evidence of identity.
        let journal = json!({
            "message_history": [
                first, rejection("retry-prompt", "write", validation_error()),
                response(SECOND, "second", "write", json!({}))
            ],
            "effects": [{"status": "outcome_unknown", "tool_name": "write", "tool_call_id": "reused"}],
        });
        assert_eq!(apply("rejections", journal).unwrap(), json!({"rejections": []}));
    }

    #[test]
    fn repairs_the_matching_turn_without_decoding_media_or_opaque_parts() {
        let first = response(FIRST, "first", "lookup", json!({"page": 1}));
        let second = response(SECOND, "second", "lookup", json!({"page": 2}));
        let media = json!({"part_kind": "user-prompt", "content": [
            {"kind": "image-url", "url": "https://example.invalid/synthetic"},
            {"kind": "provider-defined-media", "value": "opaque"},
        ]});
        let effects = json!([
            {"status": "completed", "tool_name": "lookup", "tool_call_id": "reused",
             "started_at": "2026-01-02T03:04:05.100+00:00", "arguments": {"page": 1},
             "result": {"value": "first result"}},
            {"status": "interrupted", "tool_name": "lookup", "tool_call_id": "reused",
             "started_at": "2026-01-02T03:04:06.100+00:00", "arguments": {"page": 2}}
        ]);
        let journal = json!({
            "message_history": [first, {"kind": "request", "metadata": {"x": 1}, "parts": [
                media, returned_part(("other", "reused"), &json!({"status": "interrupted"}), false),
            ]}, second],
            "effects": effects,
        });
        let actual = apply("close", journal).unwrap();
        assert_eq!(actual["history"][0], first);
        assert_eq!(actual["history"][2], second);
        assert_eq!(actual["history"][1]["parts"][0], media);
        assert_eq!(actual["history"][1]["metadata"], json!({"x": 1}));
        assert_eq!(actual["history"][1]["parts"].as_array().unwrap().len(), 2);
        assert_eq!(actual["history"][1]["parts"][1]["content"], json!({"value": "first result"}));
        assert_eq!(actual["history"][3]["parts"][0]["content"]["status"], "interrupted");
        assert_eq!(
            apply("close", json!({"message_history": actual["history"], "effects": effects})).unwrap(),
            json!({}),
        );
    }

    #[test]
    fn does_not_convert_an_unbound_receipt_or_unresolved_mutation_into_a_retry_hint() {
        let history = json!([response(FIRST, "first", "write", json!({}))]);
        for effect in [
            json!({"status": "started", "tool_name": "write", "tool_call_id": "reused", "arguments": {}}),
            json!({"status": "completed", "tool_name": "write", "tool_call_id": "reused",
                 "arguments": {"name": "other"}, "result": "already sent"}),
        ] {
            assert_eq!(
                apply("close", json!({"message_history": history, "effects": [effect]})),
                Err(CheckpointError::UnmatchedToolCall),
            );
        }
        let mut duplicate_id = history;
        duplicate_id[0]["parts"].as_array_mut().unwrap().push(json!({
            "part_kind": "tool-call", "tool_name": "read", "tool_call_id": "reused", "args": {},
        }));
        assert_eq!(
            apply("close", json!({"message_history": duplicate_id, "effects": []})),
            Err(CheckpointError::UnmatchedToolCall),
        );
    }
}
