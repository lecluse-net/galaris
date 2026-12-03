//! Browser-safe rendering of persisted live and historical traces.

use std::collections::BTreeMap;

use galaris_database::{Error, PgConnection, Row, query};
use serde_json::{Map, Value, json};

use crate::{
    activity_timing_read::{clock, time_json},
    live_projection::{credential_key, redact_bearer},
    recent_read::uuid,
};

pub(super) fn live(value: &Value, run: Option<&str>, attempt: Option<&str>) -> Option<Value> {
    let raw_run = value["run_id"].as_str().and_then(uuid)?;
    let raw_attempt = if value["attempt_id"].is_null() {
        None
    } else {
        Some(uuid(value["attempt_id"].as_str()?)?)
    };
    if Some(raw_run.as_str()) != run || (raw_attempt.is_some() && raw_attempt.as_deref() != attempt)
    {
        return None;
    }
    let at = clock(&value["last_activity_at"])?;
    let sequence = value["sequence"].as_i64()?;
    let raw = &value["result"];
    if !raw.is_object() {
        return None;
    }
    let mut result = json!({"prompt":"", "system_prompt":"", "messages":[], "execution_time":0.0, "result":"",
        "structured_output":null, "cost":0.0, "usage":usage(&raw["usage"]), "tools_used":[], "metadata":{}, "success":true});
    fields(
        &mut result,
        raw,
        &[
            "execution_time",
            "result",
            "structured_output",
            "cost",
            "success",
        ],
    );
    // The durable live writer strips prompts, private session handles and
    // metadata. Do not copy opaque saved fields directly into the browser.
    let messages: Vec<_> = raw["messages"]
        .as_array()
        .into_iter()
        .flatten()
        .rev()
        .take(40)
        .map(|message| message_view(message, 4_000))
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    result["messages"] = json!(messages);
    result["tools_used"] = json!(
        raw["tools_used"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(tool_name)
            .collect::<Vec<_>>()
    );
    Some(
        json!({"run_id":raw_run,"attempt_id":raw_attempt,"sequence":sequence,"result":result,"last_activity_at":time_json(Some(at))}),
    )
}

fn usage(raw: &Value) -> Value {
    let mut view = json!({"input_tokens":0, "output_tokens":0, "cache_read_tokens":0, "cache_write_tokens":0,
        "reasoning_tokens":0, "requests":0, "tool_calls":0, "cost":0.0, "token_quality":"unknown", "cost_quality":"unknown"});
    for (key, value) in view.as_object_mut().expect("usage object") {
        if let Some(selected) = raw.get(key) {
            *value = selected.clone();
        }
    }
    view
}

fn fields(view: &mut Value, raw: &Value, permitted: &[&str]) {
    for key in permitted {
        if let Some(value) = raw.get(key) {
            view[*key] = value.clone();
        }
    }
}

fn message_view(raw: &Value, limit: usize) -> Value {
    let mut message = json!({"type":"text","content":"","activity_ref":null,"parent_activity_ref":null,"activity_state":null,
        "tool_name":null,"tool_arguments":null,"tool_result":null,"tool_call_external_id":null,"tool_retry_number":null,
        "tool_retry_limit":null,"execution_time":0.0,"cost":0.0,"success":true,"usage":null,"stream_id":null,
        "stream_mode":"delta","stream_complete":null});
    fields(
        &mut message,
        raw,
        &[
            "type",
            "content",
            "activity_ref",
            "parent_activity_ref",
            "activity_state",
            "tool_call_external_id",
            "tool_retry_number",
            "tool_retry_limit",
            "execution_time",
            "cost",
            "success",
            "stream_id",
            "stream_mode",
            "stream_complete",
        ],
    );
    message["tool_name"] = json!(raw["tool_name"].as_str().map(tool_name));
    if raw["usage"].is_object() {
        message["usage"] = usage(&raw["usage"]);
    }
    for field in ["tool_arguments", "tool_result"] {
        if raw[field].is_object() {
            message[field] = projected(raw[field].clone(), limit);
        }
    }
    message
}

fn tool_name(mut value: &str) -> &str {
    while let Some(tail) = ["mcp__galaris__", "mcp_galaris_", "galaris_"]
        .into_iter()
        .find_map(|prefix| value.strip_prefix(prefix))
    {
        value = tail;
    }
    value
}

fn projected(value: Value, limit: usize) -> Value {
    let safe = sanitize(value, 0);
    let encoded = safe.to_string();
    if encoded.len() <= limit {
        safe
    } else {
        json!({"truncated":true,"preview": &encoded[..encoded.floor_char_boundary((limit - 128) / 2)]})
    }
}

fn sanitize(value: Value, depth: usize) -> Value {
    if depth >= 8 {
        return json!("[truncated]");
    }
    match value {
        Value::Object(object) => {
            let truncated = object.len() > 64;
            let mut out: Map<_, _> = object
                .into_iter()
                .take(64)
                .map(|(key, value)| {
                    let key: String = key.chars().take(256).collect();
                    let value = if credential_key(&key) {
                        json!("[REDACTED]")
                    } else {
                        sanitize(value, depth + 1)
                    };
                    (key, value)
                })
                .collect();
            if truncated {
                out.insert("_truncated".into(), json!(true));
            }
            Value::Object(out)
        }
        Value::Array(values) => {
            let truncated = values.len() > 64;
            let mut out: Vec<_> = values
                .into_iter()
                .take(64)
                .map(|value| sanitize(value, depth + 1))
                .collect();
            if truncated {
                out.push(json!("[truncated]"));
            }
            Value::Array(out)
        }
        Value::String(value) => json!(
            redact_bearer(&value)
                .chars()
                .take(8_000)
                .collect::<String>()
        ),
        _ => value,
    }
}

/// Only settled tool evidence after the recorded amendment scope belongs in
/// this display. Retain the newest attempt of each original runtime and never
/// return the checkpoint payload or infer new receipts.
pub(super) async fn history(
    connection: &mut PgConnection,
    ids: &[String],
) -> Result<BTreeMap<String, Vec<Value>>, Error> {
    let mut result = BTreeMap::<String, Vec<Value>>::new();
    if ids.is_empty() {
        return Ok(result);
    }
    for row in query(HISTORY).bind(ids).fetch_all(connection).await? {
        let task: String = row.try_get("task")?;
        let attempt: &str = row.try_get("attempt")?;
        let raw: &str = row.try_get("checkpoint")?;
        let checkpoint: Value = serde_json::from_str(raw).unwrap_or_default();
        let history = result.entry(task).or_default();
        history.extend(checkpoint_tools(&checkpoint, attempt));
        history.drain(..history.len().saturating_sub(40));
    }
    Ok(result)
}

fn checkpoint_tools(checkpoint: &Value, attempt: &str) -> Vec<Value> {
    if checkpoint
        .get("schema_version")
        .is_some_and(|version| version.as_i64() != Some(1))
        || !checkpoint["status"]
            .as_str()
            .is_some_and(|status| !status.trim().is_empty())
    {
        return Vec::new();
    }
    if !matches!(
        checkpoint["driver_code"].as_str(),
        Some("internal" | "claude_embedded")
    ) {
        return Vec::new();
    }
    let Some(run) = checkpoint["runtime_run_id"]
        .as_str()
        .map(str::trim)
        .filter(|run| !run.is_empty())
    else {
        return Vec::new();
    };
    let effects = checkpoint["data"]["effects"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let mut messages: Vec<_> = effects.iter().enumerate().rev()
        .filter_map(|(index, effect)| {
            let status = effect["status"].as_str()?;
            if !matches!(status, "completed" | "error_reported" | "failed") { return None }
            let name = effect["tool_name"].as_str().filter(|name| !name.is_empty())?;
            let raw_result = effect.get("result").unwrap_or(&effect["error"]);
            let decoded = raw_result.as_str().filter(|text| text.trim_start().starts_with(['{','[']))
                .and_then(|text| serde_json::from_str(text).ok()).unwrap_or_else(|| raw_result.clone());
            let result = if decoded.is_object() { decoded } else { json!({"result": decoded}) };
            let marker = effect["id"].as_str().filter(|value| !value.is_empty()).map(str::to_owned).unwrap_or_else(|| index.to_string());
            let view = message_view(&json!({"type":"tool","tool_name":name,"content":"","success":status=="completed",
                "stream_id": format!("{run}:{marker}").chars().take(500).collect::<String>(),
                "tool_call_external_id":effect["tool_call_id"].as_str().map(|value| value.chars().take(500).collect::<String>()),
                "tool_arguments":effect["arguments"], "tool_result":result}), 1_000);
            Some(json!({"attempt_id":attempt, "message":view}))
        }).take(40).collect();
    messages.reverse();
    messages
}

const HISTORY: &str = r#"
    WITH latest AS (
        SELECT DISTINCT ON (attempt.task_id, data->'agent_checkpoint'->>'driver_code', data->'agent_checkpoint'->>'runtime_run_id')
            attempt.task_id, attempt.id, attempt.attempt_number
        FROM public.task_attempts AS attempt
        WHERE attempt.task_id = ANY($1::text[]::uuid[])
          AND data->'agent_checkpoint'->>'runtime_run_id' IS NOT NULL
          AND EXISTS (SELECT 1 FROM public.task_amendments AS amendment
                      WHERE amendment.task_id = attempt.task_id AND amendment.applied_at >= attempt.started_at)
        ORDER BY attempt.task_id, data->'agent_checkpoint'->>'driver_code', data->'agent_checkpoint'->>'runtime_run_id',
            attempt.attempt_number DESC
    ), ranked AS (
        SELECT *, row_number() OVER (PARTITION BY task_id ORDER BY attempt_number DESC) AS rank FROM latest
    )
    SELECT ranked.task_id::text AS task, ranked.id::text AS attempt, (source.data->'agent_checkpoint')::text AS checkpoint
    FROM ranked JOIN public.task_attempts AS source ON source.id = ranked.id
    WHERE ranked.rank <= 4 ORDER BY ranked.task_id, ranked.rank DESC
"#;
