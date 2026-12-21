//! A bounded polling response. Only the selected row of each latest attempt,
//! active child coordination fields and sanitized tool receipts may leave Work.
use serde_json::{Value, json};
use sqlx::PgConnection;
use uuid::Uuid;

use super::{Scope, redact};
use crate::app::work::{native_recovery, native_text, native_timing};

mod checkpoints;
mod operations;

/// The owning workflow must authorize its run and supply only linked Work IDs.
/// A workflow can span several agents. Never project their private checkpoints,
/// tool history or execution results through this read.
pub(crate) async fn inspect_workflow_work_items(
    db: &mut PgConnection,
    ids: &[Uuid],
) -> Result<std::collections::HashMap<Uuid, Value>, sqlx::Error> {
    if ids.len() > 500 {
        return Err(sqlx::Error::Protocol(
            "Inspect at most 500 workflow WorkItems at once".into(),
        ));
    }
    let mut states = std::collections::HashMap::with_capacity(ids.len());
    if ids.is_empty() {
        return Ok(states);
    }
    let rows = sqlx::query_as::<_, (Uuid, Value, Value)>(include_str!("activity/workflow.sql"))
        .bind(ids)
        .fetch_all(db)
        .await?;
    for (id, mut state, mut inputs) in rows {
        operations::annotate(&mut inputs);
        for key in ["operational_state", "pause_reasons", "waits"] {
            state[key] = inputs["operational"][key].take();
        }
        states.insert(id, state);
    }
    Ok(states)
}

pub(in crate::app::work) async fn activity(
    db: &mut PgConnection,
    scope: Scope,
    ids: &[Uuid],
) -> Result<Vec<Value>, sqlx::Error> {
    let mut rows = sqlx::query_scalar::<_, Value>(include_str!("activity/snapshot.sql"))
        .bind(ids)
        .bind(scope.global)
        .bind(scope.user)
        .bind(native_text::WORKER)
        .fetch_all(&mut *db)
        .await?;
    native_timing::attach(db, &mut rows).await?;
    let amended: Vec<Uuid> = rows
        .iter()
        .filter(|row| row["_amended"] == true)
        .filter_map(|row| row["work_id"].as_str()?.parse().ok())
        .collect();
    let mut history = checkpoints::history(db, scope, &amended).await?;
    for row in &mut rows {
        operations::annotate(row);
        project(row);
        let id: Uuid = serde_json::from_value(row["work_id"].clone()).expect("database work UUID");
        row["amended_tool_history"] = Value::Array(history.remove(&id).unwrap_or_default());
        // Private SQL projection keys must never appear in an HTTP response.
        row.as_object_mut()
            .unwrap()
            .retain(|key, _| !key.starts_with('_'));
    }
    native_recovery::annotate(db, &mut rows).await?;
    Ok(rows)
}

fn visible(text: &str) -> String {
    use crate::core::editorial::fragment::{Profile, parse_fragment};
    parse_fragment(text, Profile::RichText, true)
        .and_then(|v| v.visible_text())
        .unwrap_or_else(|_| text.to_owned())
}

fn timestamp(value: &Value) -> Option<chrono::DateTime<chrono::FixedOffset>> {
    value
        .as_str()
        .and_then(|v| chrono::DateTime::parse_from_rfc3339(v).ok())
}

fn project(row: &mut Value) {
    let demand = row["_demand"]
        .as_str()
        .map(|s| visible(s).chars().take(8000).collect::<String>());
    row["original_demand"] = json!(demand);
    let mut resources = row["_resources"].take();
    if let Some(items) = resources.as_array_mut() {
        items.drain(..items.len().saturating_sub(100));
        for item in items {
            *item = json!({
                "type":item["resource_type"],"label":item.get("label").unwrap_or(&json!("")),
                "reference":item["reference"],"state":item.get("state").unwrap_or(&json!("active")),
                "producer_work_id":item["producer_work_id"]
            });
        }
        row["resources"] = resources;
    } else {
        row["resources"] = json!([]);
    }
    let mut checks = row["_preflights"].take();
    if let Some(items) = checks.as_array_mut() {
        items.drain(..items.len().saturating_sub(20));
        redact(&mut checks);
        row["scope_preflights"] = checks;
    } else {
        row["scope_preflights"] = json!([]);
    }
    if let Some(scope) = row["execution_scope"].as_object_mut() {
        scope.retain(|_, v| v.is_i64() || v.as_str().is_some_and(|s| s.chars().count() <= 100));
    }
    // A checkpoint or continuation attached to the control envelope is private.
    row["call_recovery"] =
        json!(serde_json::from_value::<native_recovery::Control>(row["call_recovery"].take()).ok());
    let live = row["_live"].take();
    if row["run_id"].is_string()
        && live["run_id"] == row["run_id"]
        && (live["attempt_id"].is_null() || live["attempt_id"] == row["latest_attempt"]["id"])
        && timestamp(&live["last_activity_at"]).is_some()
        && live["result"].is_object()
    {
        row["last_activity_at"] = live["last_activity_at"].clone();
        row["live"] = project_live(live);
    } else if row["run_id"].is_string()
        && let Some(effects) = row["_effects"].as_array()
        && let messages = native_tool_messages(effects)
        && !messages.is_empty()
    {
        row["live"] = project_live(json!({
            "run_id":row["run_id"], "attempt_id":row["latest_attempt"]["id"],
            "sequence":effects.len(), "last_activity_at":row["last_activity_at"],
            "result":{"messages":messages,"execution_time":0,"cost":0,
                      "result":"","tools_used":[],"success":true}
        }));
    } else {
        row["live"] = Value::Null;
    }
    let runtime = row["_runtime"].take();
    if row["run_id"].is_string()
        && runtime["run_id"] == row["run_id"]
        && timestamp(&runtime["at"]) > timestamp(&row["last_activity_at"])
    {
        row["last_activity_at"] = runtime["at"].clone();
    }
}

// Embedded tool inputs and outputs are sealed. Unlike historical checkpoints,
// only the public operation identity, name and outcome may leave the journal.
pub(super) fn native_tool_messages(effects: &[Value]) -> Vec<Value> {
    effects[effects.len().saturating_sub(40)..].iter().filter_map(|effect| {
        let operation = Uuid::parse_str(effect["operation_id"].as_str()?).ok()?;
        let name = effect["tool_name"].as_str()?;
        if name.is_empty() || name.len() > 128 || !name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_') {
            return None;
        }
        let rejected = effect["rejected"].as_bool()?;
        Some(json!({
            "type":"tool","content":"","tool_name":name,"tool_arguments":null,
            "tool_result":rejected.then(||json!({"error":"Tool call rejected."})),
            "execution_time":0,"cost":0,"success":!rejected,
            "stream_id":operation,"stream_mode":"snapshot","stream_complete":true
        }))
    }).collect()
}

fn project_live(mut live: Value) -> Value {
    let mut result = live["result"].take();
    result.as_object_mut().unwrap().retain(|k, _| {
        matches!(
            k.as_str(),
            "messages"
                | "execution_time"
                | "result"
                | "structured_output"
                | "cost"
                | "usage"
                | "tools_used"
                | "success"
        )
    });
    result["prompt"] = "".into();
    result["system_prompt"] = "".into();
    result["metadata"] = json!({});
    if let Some(messages) = result["messages"].as_array_mut() {
        messages.drain(..messages.len().saturating_sub(40));
        for message in messages {
            let Some(fields) = message.as_object_mut() else {
                continue;
            };
            fields.retain(|k, _| {
                matches!(
                    k.as_str(),
                    "type"
                        | "content"
                        | "activity_ref"
                        | "parent_activity_ref"
                        | "activity_state"
                        | "tool_name"
                        | "tool_arguments"
                        | "tool_result"
                        | "tool_call_external_id"
                        | "tool_retry_number"
                        | "tool_retry_limit"
                        | "execution_time"
                        | "cost"
                        | "success"
                        | "usage"
                        | "stream_id"
                        | "stream_mode"
                        | "stream_complete"
                )
            });
            if let Some(Value::String(text)) = fields.get_mut("content")
                && let Some((index, _)) = text.char_indices().rev().nth(3999)
            {
                text.drain(..index);
            }
            for key in ["tool_arguments", "tool_result"] {
                if let Some(payload) = fields.get_mut(key) {
                    *payload = checkpoints::preview(payload.take(), 4000);
                }
            }
        }
    }
    json!({"run_id":live["run_id"],"attempt_id":live["attempt_id"],"sequence":live["sequence"],
        "last_activity_at":live["last_activity_at"],"result":result})
}

#[cfg(test)]
mod tests;
