//! Recovery decisions for the standard persisted driver envelopes.
//! A reconciliation verdict allows observing the original operation, not sending it again.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

mod native_harness;

pub use fernet::Fernet as JournalCipher;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Safe,
    Reconcile,
    Unsafe,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Assessment {
    pub state: State,
    pub reason: &'static str,
    pub execution_strategy: &'static str,
}

impl Assessment {
    pub fn resumable(&self) -> bool {
        self.state != State::Unsafe
    }

    fn new(state: State, reason: &'static str) -> Self {
        Self {
            state,
            reason,
            execution_strategy: "direct",
        }
    }
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum Retry {
    Keep,
    Archive,
    Replace { fields: Map<String, Value> },
    Invalid,
}

struct Envelope<'a> {
    driver: &'a str,
    runtime: &'a str,
    status: &'a str,
    data: &'a Value,
    result: &'a Value,
}

impl<'a> Envelope<'a> {
    fn read(value: &'a Value) -> Option<Self> {
        let fields = value.as_object()?;
        if fields
            .get("schema_version")
            .is_some_and(|version| version.as_i64() != Some(1))
        {
            return None;
        }
        let driver = nonempty(&value["driver_code"])?;
        let runtime = nonempty(&value["runtime_run_id"])?;
        let status = nonempty(&value["status"])?;
        let result = &value["result"];
        if result.is_object() && !valid_result(result) {
            return None;
        }
        Some(Self {
            driver,
            runtime,
            status,
            data: &value["data"],
            result,
        })
    }

    fn success(&self) -> bool {
        self.result.is_object() && self.result["success"].as_bool().unwrap_or(true)
    }
}

fn valid_result(result: &Value) -> bool {
    if result["prompt"].as_str().is_none()
        || result
            .get("success")
            .is_some_and(|success| !success.is_boolean())
        || result.get("schema_version").is_some_and(|version| {
            !matches!(
                version.as_str(),
                Some("galaris.execution-result/v1" | "galaris.execution-result/v2")
            )
        })
        || result
            .get("messages")
            .is_some_and(|messages| !messages.is_array())
    {
        return false;
    }
    let disposition = result.get("disposition").unwrap_or(&Value::Null);
    if result
        .get("authorization_requests")
        .is_some_and(|requests| {
            requests
                .as_array()
                .is_none_or(|entries| !entries.iter().all(uuid))
        })
    {
        return false;
    }
    match (result.get("disposition"), disposition.as_str()) {
        (None, _) | (_, Some("completed")) => true,
        (_, Some("waiting_for_authorization" | "waiting_for_children")) => {
            let requests = result["authorization_requests"].as_array();
            let has_requests = requests.is_some_and(|values| !values.is_empty());
            result["schema_version"] == "galaris.execution-result/v2"
                && result["success"] == false
                && result["failure"].is_null()
                && has_requests == (*disposition == "waiting_for_authorization")
        }
        _ => false,
    }
}

/// Validate the stored fields a scheduler may safely interpret as a recovery receipt.
/// A separate presentation layer still owns rendering the result and its trace.
pub fn valid_recovery_envelope(value: &Value) -> bool {
    let Some(envelope) = Envelope::read(value) else {
        return false;
    };
    if !envelope.data.is_object() {
        return false;
    }
    let result = envelope.result;
    if result.is_null() {
        return true;
    }
    result.is_object()
        && result.get("result").is_none_or(Value::is_string)
        && result.get("metadata").is_none_or(Value::is_object)
        && result.get("messages").is_none_or(|messages| {
            messages.as_array().is_some_and(|messages| {
                messages.iter().all(|message| {
                    matches!(
                        message["type"].as_str(),
                        Some("text" | "audio" | "image" | "video" | "tool")
                    ) && message["content"].is_string()
                })
            })
        })
}

fn nonempty(value: &Value) -> Option<&str> {
    value
        .as_str()
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::String(value) => !value.is_empty(),
        Value::Number(value) => value.as_f64() != Some(0.0),
        Value::Array(value) => !value.is_empty(),
        Value::Object(value) => !value.is_empty(),
    }
}

fn uuid(value: &Value) -> bool {
    value.as_str().is_some_and(|value| {
        let compact: String = value
            .replace("urn:", "")
            .replace("uuid:", "")
            .trim_matches(['{', '}'])
            .chars()
            .filter(|ch| *ch != '-')
            .collect();
        compact.len() == 32 && compact.bytes().all(|ch| ch.is_ascii_hexdigit())
    })
}

pub(super) fn canonical_uuid(value: &str) -> bool {
    value.len() == 36
        && value.bytes().enumerate().all(|(index, ch)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                ch == b'-'
            } else {
                ch.is_ascii_digit() || (b'a'..=b'f').contains(&ch)
            }
        })
}

fn status(effect: &Value) -> &str {
    effect["status"].as_str().unwrap_or_default()
}

fn effect_policy(effect: &Value) -> &str {
    effect
        .get("effect_policy")
        .map_or("non_idempotent", |policy| {
            policy.as_str().unwrap_or_default()
        })
}

fn read_or_idempotent(effect: &Value) -> bool {
    matches!(
        effect["effect_policy"].as_str(),
        Some("read" | "idempotent")
    )
}

fn document_root(effect: &Value) -> bool {
    let Some((scheme, locator)) = effect["arguments"]["path"]
        .as_str()
        .and_then(|path| path.trim().split_once("://"))
    else {
        return false;
    };
    if !scheme.eq_ignore_ascii_case("document") && !scheme.eq_ignore_ascii_case("data") {
        return false;
    }
    // At the collection root only empty segments and '.' are permitted. An
    // encoded slash/dot is normalized too, but never a query, fragment or '..'.
    let location = locator
        .trim()
        .replace('\\', "/")
        .to_ascii_lowercase()
        .replace("%2f", "/")
        .replace("%2e", ".");
    location
        .split('/')
        .all(|segment| matches!(segment, "" | "."))
}

fn native_creation(effect: &Value) -> bool {
    effect["native_document_creation"] == true
        && effect["tool_name"] == "file_create"
        && (matches!(status(effect), "started" | "outcome_unknown")
            || (status(effect) == "error_reported" && effect["outcome"] == "unknown"))
        && uuid(&effect["operation_id"])
        && document_root(effect)
}

fn mcp_operation(effect: &Value) -> bool {
    effect["tool_name"].is_string() && uuid(&effect["operation_id"])
}

fn mcp_receipt(effect: &Value) -> bool {
    effect["mcp_receipt"] == true && mcp_operation(effect)
}

fn mcp_dispatch(effect: &Value) -> bool {
    uuid(&effect["mcp_dispatch_attempt"]) && mcp_operation(effect)
}

fn console(effect: &Value) -> bool {
    matches!(
        effect["tool_name"].as_str(),
        Some("console_exec" | "console_start")
    )
}

fn internal(envelope: &Envelope<'_>) -> Assessment {
    use State::*;
    let data = envelope.data;
    let Some(version @ 1..=5) = data["version"].as_i64() else {
        return Assessment::new(Unsafe, "Unsupported internal checkpoint version.");
    };
    let effects = match data.get("effects") {
        None => &[][..],
        Some(Value::Array(array)) => array.as_slice(),
        _ => return Assessment::new(Unsafe, "Invalid internal effect journal."),
    };
    let marked = data["resume_reconcilable"] == true;
    let mut unresolved = false;
    let mut blocking = Vec::new();
    for (index, effect) in effects.iter().enumerate() {
        if !effect.is_object() {
            return Assessment::new(Unsafe, "Invalid internal effect record.");
        }
        let state = status(effect);
        let policy = effect_policy(effect);
        if !matches!(
            state,
            "started"
                | "outcome_unknown"
                | "completed"
                | "failed"
                | "error_reported"
                | "interrupted"
                | "waiting_for_authorization"
                | "not_dispatched"
        ) || !matches!(policy, "read" | "idempotent" | "non_idempotent")
        {
            return Assessment::new(Unsafe, "Unknown effect state or safety policy.");
        }
        if state == "interrupted" && !read_or_idempotent(effect) {
            return Assessment::new(Unsafe, "Interrupted effect is not replay-safe.");
        }
        if state == "not_dispatched"
            && (version != 5 || !mcp_dispatch(effect) || effect["outcome"] != "rejected")
        {
            return Assessment::new(Unsafe, "Invalid undispatched effect.");
        }
        if state == "error_reported" {
            let result = &effect["result"];
            if !matches!(version, 4 | 5)
                || !matches!(effect["outcome"].as_str(), Some("unknown" | "rejected"))
                || result["schema"] != "galaris.tool-error/v1"
                || result["status"] != "error"
                || result["outcome"] != effect["outcome"]
            {
                return Assessment::new(Unsafe, "Invalid reported tool error.");
            }
        }
        if state == "waiting_for_authorization"
            && (version != 5
                || effect["outcome"] != "rejected"
                || !truthy(&effect["authorization_request_id"]))
        {
            return Assessment::new(Unsafe, "Invalid authorization waiting record.");
        }
        if policy == "non_idempotent"
            && (matches!(state, "started" | "outcome_unknown")
                || state == "failed" && effect["outcome"] != "rejected"
                || state == "error_reported" && native_creation(effect))
        {
            unresolved = true;
            let recoverable = (version >= 3
                && marked
                && console(effect)
                && truthy(&effect["operation_id"])
                && truthy(&effect["recovery_scope"]))
                || (version == 5
                    && ((native_creation(effect) && (marked || state == "error_reported"))
                        || (marked && (mcp_receipt(effect) || mcp_dispatch(effect)))));
            if !recoverable {
                blocking.push(index);
            }
        }
    }
    if unresolved {
        if !blocking.is_empty()
            && matches!(envelope.status, "running" | "interrupted" | "waiting_for_authorization")
            && super::repair::proves_rejections(data, effects, &blocking)
        {
            return Assessment::new(Reconcile, "Historical tool rejections require journal repair.");
        }
        Assessment::new(
            if blocking.is_empty() { Reconcile } else { Unsafe },
            "Unacknowledged effects require reconciliation.",
        )
    } else if data["resume_safe"] == true {
        Assessment::new(Safe, "")
    } else {
        Assessment::new(Unsafe, "No effect safety marker.")
    }
}

fn claude_effects(data: &Value) -> Option<&[Value]> {
    if data["format"] != "galaris.claude-effects/v1" {
        return None;
    }
    let effects = data["effects"].as_array()?;
    effects
        .iter()
        .all(|effect| {
            effect.is_object()
                && matches!(
                    status(effect),
                    "completed"
                        | "rejected"
                        | "started"
                        | "outcome_unknown"
                        | "waiting_for_authorization"
                )
        })
        .then_some(effects)
}

fn document_receipt(effect: &Value) -> bool {
    fn decode(value: &Value) -> Value {
        if let Some(text) = value.as_str()
            && matches!(text.trim_start().chars().next(), Some('{' | '['))
            && let Ok(parsed) = serde_json::from_str(text)
        {
            return parsed;
        }
        value.clone()
    }
    if effect["tool_name"] != "file_create" || !document_root(effect) {
        return false;
    }
    let mut receipt = decode(&effect["result"]);
    if receipt.as_object().is_some_and(|map| {
        map.contains_key("result")
            && (map.len() == 1 || (map.len() == 2 && map.contains_key("argument_warning")))
    }) {
        receipt = decode(&receipt["result"]);
    }
    receipt["operation"] == "create"
        && receipt["state"] == "created"
        && receipt["revision"]
            .as_i64()
            .is_some_and(|revision| revision >= 1)
        && receipt["uri"]
            .as_str()
            .and_then(|uri| uri.split_once("://"))
            .is_some_and(|(scheme, id)| matches!(scheme, "document" | "data") && canonical_uuid(id))
}

fn claude(envelope: &Envelope<'_>) -> Assessment {
    use State::*;
    let Some(effects) = claude_effects(envelope.data) else {
        return Assessment::new(Unsafe, "Invalid Claude effect journal.");
    };
    let settled = |effect: &Value| matches!(status(effect), "completed" | "rejected");
    if envelope.status == "waiting_for_authorization"
        && let Some((last, previous)) = effects.split_last()
        && status(last) == "waiting_for_authorization"
        && previous.iter().all(settled)
    {
        let receipt = &last["result"];
        let valid = uuid(&receipt["authorization_request_id"])
            && uuid(&last["operation_id"])
            && ["sealed_continuation"].iter().all(|key| {
                receipt[*key]
                    .as_str()
                    .is_some_and(|value| !value.is_empty())
            })
            && ["tool_call_id", "tool_name"]
                .iter()
                .all(|key| last[*key].as_str().is_some_and(|value| !value.is_empty()))
            && last["arguments"].is_object()
            && matches!(
                last["effect_policy"].as_str(),
                Some("read" | "idempotent" | "non_idempotent")
            );
        return if valid {
            Assessment::new(Reconcile, "")
        } else {
            Assessment::new(Unsafe, "Invalid Claude authorization receipt.")
        };
    }
    let recover_console = |effect: &Value| {
        console(effect)
            && uuid(&effect["operation_id"])
            && effect["recovery_scope"]
                .as_str()
                .is_some_and(|scope| !scope.is_empty())
            && matches!(status(effect), "started" | "outcome_unknown" | "completed")
    };
    let recoverable = matches!(
        envelope.status,
        "running" | "interrupted" | "waiting_for_console_receipt"
    ) && effects
        .iter()
        .filter(|effect| !settled(effect))
        .all(|effect| {
            matches!(status(effect), "started" | "outcome_unknown")
                && (recover_console(effect)
                    || native_creation(effect)
                    || mcp_receipt(effect)
                    || mcp_dispatch(effect)
                    || read_or_idempotent(effect))
        })
        && (effects.iter().any(recover_console)
            || (effects.iter().any(|effect| status(effect) != "rejected")
                && effects
                    .iter()
                    .filter(|effect| status(effect) == "completed")
                    .all(|effect| document_receipt(effect) || mcp_receipt(effect))));
    if recoverable {
        return Assessment::new(Reconcile, "");
    }
    if effects.iter().any(|effect| !settled(effect)) {
        return Assessment::new(
            Unsafe,
            "Claude tool effects or authorization are unresolved.",
        );
    }
    if effects.iter().any(|effect| status(effect) == "completed") {
        if envelope.status == "waiting_for_children"
            && envelope.data["child_wait_requested"] == true
        {
            return Assessment::new(Reconcile, "");
        }
        if envelope.status != "completed" || !envelope.success() {
            return Assessment::new(
                Unsafe,
                "Claude lost its continuation after a confirmed tool effect.",
            );
        }
    }
    Assessment::new(Safe, "")
}

fn managed_identity(envelope: &Envelope<'_>) -> bool {
    envelope.data["version"].as_i64() == Some(1)
        && truthy(&envelope.data["run_context"])
        && envelope.runtime.chars().count() == 64
}

/// Unknown or deliberately opaque policies retain their owner's compatibility port.
pub fn assess(value: &Value) -> Option<Assessment> {
    assess_owned(value, None, None)
}

/// Assess persisted evidence without opening a new driver run. The Task owner
/// is optional for driver-level inspection, but required by the scheduler.
pub fn assess_owned(
    value: &Value,
    cipher: Option<&JournalCipher>,
    task: Option<&str>,
) -> Option<Assessment> {
    use State::*;
    let Some(envelope) = Envelope::read(value) else {
        return Some(Assessment::new(
            Unsafe,
            "Invalid agent checkpoint envelope.",
        ));
    };
    Some(match envelope.driver {
        "internal" => internal(&envelope),
        "claude_embedded" => claude(&envelope),
        "hermes" => {
            let strategy = if !truthy(&envelope.data["execution_strategy"]) {
                Some("direct")
            } else {
                envelope.data["execution_strategy"].as_str()
            };
            let strategy = match strategy {
                Some("direct") => "direct",
                Some("kanban") => "kanban",
                _ => {
                    return Some(Assessment::new(
                        Unsafe,
                        "Unknown Hermes checkpoint strategy.",
                    ));
                }
            };
            if envelope.runtime.starts_with("pending:")
                && (strategy != "kanban" || !truthy(&envelope.data["idempotency_key"]))
            {
                return Some(Assessment::new(
                    Unsafe,
                    "Missing remote admission idempotency key.",
                ));
            }
            Assessment {
                state: Reconcile,
                reason: "Observe the existing remote run; do not replay its effects.",
                execution_strategy: strategy,
            }
        }
        "openai_messages" if !managed_identity(&envelope) => Assessment::new(
            Unsafe,
            "The managed runtime checkpoint identity is incomplete or unsupported.",
        ),
        "openai_messages" => match envelope.status {
            "interrupted" => Assessment::new(
                Reconcile,
                "Observe the interrupted managed runtime; do not restart it.",
            ),
            "running" | "waiting_for_authorization" | "waiting_for_children" => {
                Assessment::new(Safe, "")
            }
            _ => Assessment::new(Unsafe, "The managed runtime has no resumable state."),
        },
        "rust_task_pilot" => native_harness::assess(&envelope, cipher, task),
        _ => return None,
    })
}

/// Bind native Deep evidence to the session as well as the submission.
/// Other drivers still negotiate their own checkpoint formats.
pub fn assess_deep(value: &Value, submission: &str, session: &str) -> Option<Assessment> {
    if value["driver_code"] != "rust_task_pilot" || value["runtime_run_id"] != submission {
        return None;
    }
    Some(match Envelope::read(value) {
        Some(envelope) => native_harness::assess_deep(&envelope, Some(session)),
        None => Assessment::new(State::Unsafe, "Invalid agent checkpoint envelope."),
    })
}

/// Assess embedded Deep drivers whose persisted recovery contract is native.
pub fn assess_scoped_deep(
    value: &Value,
    driver: &str,
    submission: &str,
    session: &str,
) -> Option<Assessment> {
    if value["driver_code"] != driver
        || value["runtime_run_id"] != submission
        || !valid_recovery_envelope(value)
    {
        return None;
    }
    match driver {
        "rust_task_pilot" => assess_deep(value, submission, session),
        "claude_embedded" => assess(value),
        _ => None,
    }
}

/// Authenticate and materialize the private journal for the admitted Task.
/// The caller still owns live catalogue and authorization checks.
pub fn restore_task_journal(
    checkpoint: &Value,
    cipher: Option<&JournalCipher>,
    task: &str,
) -> Result<Value, &'static str> {
    let envelope = rust_task_envelope(checkpoint)?;
    let version = envelope.data["version"]
        .as_i64()
        .ok_or("Missing Task journal version.")?;
    let document = match version {
        2 => envelope.data["task_loop"].clone(),
        3 | 4 => {
            let token = envelope.data["sealed_task_loop"]
                .as_str()
                .ok_or("Missing sealed Task journal.")?;
            let bytes = cipher
                .ok_or("Missing Task journal key.")?
                .decrypt(token)
                .map_err(|_| "Invalid Task journal authentication.")?;
            serde_json::from_slice(&bytes).map_err(|_| "Invalid Task journal document.")?
        }
        _ => return Err("Unsupported Task journal version."),
    };
    if !native_harness::validate_task_journal(&envelope, task, version, &document) {
        return Err("Invalid Task journal or run binding.");
    }
    Ok(document)
}

/// Validate before encrypting. Plain journals must never become part of the
/// checkpoint patch that is written to JSONB.
pub fn seal_task_journal(
    checkpoint: &Value,
    cipher: &JournalCipher,
    task: &str,
    document: &Value,
) -> Result<String, &'static str> {
    let envelope = rust_task_envelope(checkpoint)?;
    let Some(version @ (3 | 4)) = envelope.data["version"].as_i64() else {
        return Err("A private Task journal requires a sealed checkpoint version.");
    };
    if checkpoint["request_run_id"] != envelope.runtime
        || !matches!(
            envelope.status,
            "running" | "completed" | "waiting_for_authorization" | "waiting_for_children"
        )
        || envelope.data.get("sealed_task_loop").is_some()
        || envelope.data.get("task_loop").is_some()
        || envelope.data.get("rust_deep_turn").is_some()
        || !native_harness::validate_task_journal(&envelope, task, version, document)
    {
        return Err("Invalid private Task journal or run binding.");
    }
    let bytes = serde_json::to_vec(document).map_err(|_| "Invalid private Task journal.")?;
    Ok(cipher.encrypt(&bytes))
}

fn rust_task_envelope(checkpoint: &Value) -> Result<Envelope<'_>, &'static str> {
    Envelope::read(checkpoint)
        .filter(|envelope| envelope.driver == "rust_task_pilot")
        .ok_or("Invalid Rust Task checkpoint envelope.")
}

pub fn prepare_retry(value: &Value) -> Option<Retry> {
    let Some(envelope) = Envelope::read(value) else {
        return Some(Retry::Invalid);
    };
    Some(match envelope.driver {
        "internal" => reset_result(&envelope),
        "claude_embedded"
            if claude_effects(envelope.data).is_some_and(|effects| {
                effects.iter().all(|effect| status(effect) == "rejected")
            }) =>
        {
            reset_result(&envelope)
        }
        "claude_embedded" | "hermes" | "rust_task_pilot" => Retry::Keep,
        "openai_messages" if managed_identity(&envelope) => Retry::Archive,
        "openai_messages" => Retry::Invalid,
        _ => return None,
    })
}

fn reset_result(envelope: &Envelope<'_>) -> Retry {
    if envelope.status == "interrupted" && !envelope.result.is_object() {
        return Retry::Keep;
    }
    let mut fields = Map::from_iter([
        ("status".into(), json!("interrupted")),
        ("result".into(), Value::Null),
        ("driver_code".into(), json!(envelope.driver)),
        ("runtime_run_id".into(), json!(envelope.runtime)),
    ]);
    if !envelope.data.is_object() {
        fields.insert("data".into(), json!({}));
    }
    Retry::Replace { fields }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ambiguous_write_needs_the_operation_contract_in_addition_to_the_resume_marker() {
        let mut checkpoint = json!({
            "driver_code": "internal", "runtime_run_id": "test-run", "status": "interrupted",
            "data": {"version": 5, "resume_safe": true, "resume_reconcilable": true, "effects": [{
                "status": "started", "tool_name": "file_create", "native_document_creation": true,
                "operation_id": "fd322e50-8afa-466e-a6ee-24e95fac30a3",
                "arguments": {"path": "document://%2e%2e/"}
            }]}
        });
        assert_eq!(assess(&checkpoint).unwrap().state, State::Unsafe);
        checkpoint["data"]["effects"][0]["arguments"]["path"] = json!("document://");
        assert_eq!(assess(&checkpoint).unwrap().state, State::Reconcile);
        assert_eq!(prepare_retry(&checkpoint), Some(Retry::Keep));
    }

    #[test]
    fn historical_rejections_admit_only_reconciliation_of_the_original_effects() {
        let history = json!([
            {"kind": "response", "timestamp": "2026-01-02T03:04:05Z",
             "parts": [{"part_kind": "tool-call", "tool_name": "sample_write", "tool_call_id": "id", "args": {}}]},
            {"kind": "request", "parts": [
                {"part_kind": "retry-prompt", "tool_name": "sample_write", "tool_call_id": "id",
                 "content": [{"type": "missing", "loc": ["name"], "msg": "required"}]},
            ]},
        ]);
        let effect = json!({
            "status": "outcome_unknown", "tool_name": "sample_write", "tool_call_id": "id", "arguments": {},
            "started_at": "2026-01-02T03:04:05.001+00:00",
        });
        let mut checkpoint = json!({
            "driver_code": "internal", "runtime_run_id": "original-run", "status": "interrupted",
            "data": {"version": 4, "resume_safe": false, "effects": [effect], "message_history": history},
        });
        assert_eq!(assess(&checkpoint).unwrap().state, State::Reconcile);
        checkpoint["status"] = json!("completed");
        assert_eq!(assess(&checkpoint).unwrap().state, State::Unsafe);
        checkpoint["status"] = json!("interrupted");
        let effects = checkpoint["data"]["effects"].as_array_mut().unwrap();
        effects.push(json!({"status": "started", "tool_name": "sample_write", "tool_call_id": "different-id"}));
        assert_eq!(assess(&checkpoint).unwrap().state, State::Unsafe);
        checkpoint["data"]["effects"] = json!([effect, effect]);
        assert_eq!(assess(&checkpoint).unwrap().state, State::Unsafe);
        checkpoint["data"]["effects"] = json!([effect]);
        checkpoint["data"]["message_history"][1]["parts"][0]["content"] = json!("tool error");
        assert_eq!(assess(&checkpoint).unwrap().state, State::Unsafe);
    }

    #[test]
    fn manual_retry_archives_remote_authority_without_changing_automatic_observation() {
        let checkpoint = json!({
            "driver_code": "openai_messages", "runtime_run_id": "1".repeat(64), "status": "interrupted",
            "data": {"version": 1, "run_context": "synthetic-authority"}
        });
        assert_eq!(assess(&checkpoint).unwrap().state, State::Reconcile);
        assert_eq!(prepare_retry(&checkpoint), Some(Retry::Archive));
        let mut mismatched = checkpoint;
        mismatched["schema_version"] = json!(2);
        assert!(!assess(&mismatched).unwrap().resumable());
        assert_eq!(prepare_retry(&mismatched), Some(Retry::Invalid));
    }
}
