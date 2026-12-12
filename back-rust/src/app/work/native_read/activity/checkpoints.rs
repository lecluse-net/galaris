//! Read-only projections of the scheduler's checkpoint protocols. Never return
//! raw checkpoints or use a polling response to authorize a subsequent action.
use std::collections::BTreeMap;

use serde_json::{Value, json};
use sqlx::PgConnection;
use uuid::Uuid;

use super::{Scope, redact};

const UNSAFE: &str = "The driver cannot safely amend the current execution checkpoint.";

pub(super) fn blocker(ops: &Value, leased: bool) -> Option<&'static str> {
    let checkpoint = &ops["checkpoint"];
    if checkpoint.is_null() {
        return (leased || ops["identity"] == true).then_some(
            "Execution has no checkpoint that can safely accept an objective amendment.",
        );
    }
    if checkpoint["schema_version"] != 1
        || ["driver_code", "runtime_run_id", "status"]
            .iter()
            .any(|key| {
                checkpoint[*key]
                    .as_str()
                    .is_none_or(|v| v.trim().is_empty())
            })
    {
        return Some(UNSAFE);
    }
    if ops["identity"] == true && ops["driver"] != checkpoint["driver_code"] {
        return Some("The execution identity and checkpoint belong to different drivers.");
    }
    let data = &checkpoint["data"];
    let can_rebase = match checkpoint["driver_code"].as_str() {
        Some("internal") => internal_rebase(data),
        Some("claude_embedded") => {
            data["format"] == "galaris.claude-effects/v1"
                && data["effects"]
                    .as_array()
                    .is_some_and(|items| items.iter().all(|effect| effect["status"] == "rejected"))
        }
        _ => false,
    };
    (!can_rebase).then_some(UNSAFE)
}

fn uuid(value: &Value) -> bool {
    value.as_str().is_some_and(|s| Uuid::parse_str(s).is_ok())
}

fn internal_rebase(data: &Value) -> bool {
    let Some(version @ 1..=5) = data["version"].as_u64() else {
        return false;
    };
    let mut unresolved = false;
    let marked = data["resume_reconcilable"] == true;
    let Some(effects) = data["effects"].as_array() else {
        return false;
    };
    for effect in effects {
        let policy = effect
            .get("effect_policy")
            .map_or(Some("non_idempotent"), Value::as_str);
        let non_idempotent = match policy {
            Some("non_idempotent") => true,
            Some("read" | "idempotent") => false,
            _ => return false,
        };
        let operation = uuid(&effect["operation_id"]) && effect["tool_name"].is_string();
        let mcp = operation && uuid(&effect["mcp_dispatch_attempt"]);
        let rejected = effect["outcome"] == "rejected";
        let document = operation
            && effect["native_document_creation"] == true
            && effect["tool_name"] == "file_create"
            && matches!(
                effect["arguments"]["path"].as_str(),
                Some("document://" | "data://")
            );
        let ambiguous = match effect["status"].as_str() {
            Some("started" | "outcome_unknown") => true,
            Some("failed") => !rejected,
            Some("completed") => false,
            Some("interrupted") if !non_idempotent => false,
            Some("not_dispatched") if version == 5 && mcp && rejected => false,
            Some("error_reported")
                if version >= 4
                    && (rejected || effect["outcome"] == "unknown")
                    && effect["result"]["schema"] == "galaris.tool-error/v1"
                    && effect["result"]["status"] == "error"
                    && effect["result"]["outcome"] == effect["outcome"] =>
            {
                document && !rejected
            }
            Some("waiting_for_authorization")
                if version == 5
                    && rejected
                    && effect["authorization_request_id"]
                        .as_str()
                        .is_some_and(|s| !s.is_empty()) =>
            {
                false
            }
            _ => return false,
        };
        if !non_idempotent || !ambiguous {
            continue;
        }
        unresolved = true;
        let console = marked
            && matches!(
                effect["tool_name"].as_str(),
                Some("console_exec" | "console_start")
            )
            && ["operation_id", "recovery_scope"]
                .iter()
                .all(|key| effect[*key].as_str().is_some_and(|s| !s.is_empty()));
        let receipt = version == 5
            && ((document && (marked || effect["status"] == "error_reported"))
                || marked && (mcp || operation && effect["mcp_receipt"] == true));
        if version < 3 || !(console || receipt) {
            return false;
        }
    }
    unresolved || data["resume_safe"] == true
}

fn bound(value: Value, depth: usize) -> Value {
    if depth >= 8 {
        return "[truncated]".into();
    }
    match value {
        Value::Array(values) => {
            let more = values.len() > 64;
            let mut selected: Vec<_> = values
                .into_iter()
                .take(64)
                .map(|v| bound(v, depth + 1))
                .collect();
            if more {
                selected.push("[truncated]".into());
            }
            Value::Array(selected)
        }
        Value::Object(object) => {
            let more = object.len() > 64;
            let mut selected: serde_json::Map<_, _> = object
                .into_iter()
                .take(64)
                .map(|(key, value)| (key.chars().take(256).collect(), bound(value, depth + 1)))
                .collect();
            if more {
                selected.insert("_truncated".into(), true.into());
            }
            Value::Object(selected)
        }
        Value::String(s) => s.chars().take(8000).collect::<String>().into(),
        other => other,
    }
}

pub(super) fn preview(mut payload: Value, limit: usize) -> Value {
    if !payload.is_object() {
        return Value::Null;
    }
    // Redact before applying any presentation limits. In particular a preview
    // must not show the first bytes of a long token.
    redact(&mut payload);
    let value = bound(payload, 0);
    let encoded = value.to_string();
    if encoded.len() <= limit {
        return value;
    }
    let mut end = (limit - 128) / 2;
    while !encoded.is_char_boundary(end) {
        end -= 1;
    }
    json!({"truncated":true,"preview":&encoded[..end]})
}

pub(super) fn tool_name(mut value: &str) -> &str {
    while let Some(short) = ["mcp__galaris__", "mcp_galaris_", "galaris_"]
        .into_iter()
        .find_map(|prefix| value.strip_prefix(prefix))
    {
        value = short;
    }
    value
}

#[derive(sqlx::FromRow)]
struct Receipt {
    work_id: Uuid,
    attempt_id: Uuid,
    runtime: String,
    effect_index: i64,
    effect: Value,
}

impl Receipt {
    fn message(mut self) -> Value {
        let effect = &mut self.effect;
        let mut result = effect
            .get_mut("result")
            .map(Value::take)
            .unwrap_or_else(|| effect["error"].take());
        if let Some(text) = result.as_str()
            && text.trim_start().starts_with(['{', '['])
            && let Ok(parsed) = serde_json::from_str::<Value>(text)
        {
            result = parsed;
        }
        if !result.is_object() {
            result = json!({"result":result});
        }
        let arguments = preview(effect["arguments"].take(), 1000);
        let result = preview(result, 1000);
        let effect_id = effect["id"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| self.effect_index.to_string());
        let stream = format!("{}:{effect_id}", self.runtime)
            .chars()
            .take(500)
            .collect::<String>();
        let external = effect["tool_call_id"]
            .as_str()
            .map(|s| s.chars().take(500).collect::<String>());
        let name = tool_name(effect["tool_name"].as_str().unwrap_or_default());
        json!({"attempt_id":self.attempt_id,"message":{
            "type":"tool","content":"","activity_ref":null,"parent_activity_ref":null,"activity_state":null,
            "tool_name":name,"tool_arguments":arguments,"tool_result":result,"tool_call_external_id":external,
            "tool_retry_number":null,"tool_retry_limit":null,"execution_time":0.0,"cost":0.0,
            "success":effect["status"]=="completed","usage":null,"stream_id":stream,
            "stream_mode":"delta","stream_complete":null}})
    }
}

pub(super) async fn history(
    db: &mut PgConnection,
    scope: Scope,
    ids: &[Uuid],
) -> Result<BTreeMap<Uuid, Vec<Value>>, sqlx::Error> {
    let mut result = BTreeMap::<Uuid, Vec<Value>>::new();
    if ids.is_empty() {
        return Ok(result);
    }
    for receipt in sqlx::query_as::<_, Receipt>(include_str!("history.sql"))
        .bind(ids)
        .bind(scope.global)
        .bind(scope.user)
        .fetch_all(db)
        .await?
    {
        result
            .entry(receipt.work_id)
            .or_default()
            .push(receipt.message());
    }
    for messages in result.values_mut() {
        messages.drain(..messages.len().saturating_sub(40));
    }
    Ok(result)
}
