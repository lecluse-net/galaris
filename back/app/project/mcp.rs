//! Native tools share the API transaction rules. A visible MCP token cannot
//! approve an operation or supply an alternate identity.
use super::{Caller, Tx, denied, invalid, is_read, run};
use crate::{
    app::services::native_capabilities::{self, Tool},
    core::{http::ApiError, params::crypto::Encryption},
};
use serde_json::{Value, json};
use sqlx::{Acquire, Postgres, Transaction};
use std::sync::LazyLock;
use uuid::Uuid;

static INPUTS: LazyLock<Value> = LazyLock::new(|| {
    serde_json::from_str(include_str!("inputs.json")).expect("project tool contracts")
});

pub(crate) fn definition(tool: &Tool) -> Value {
    let mut definition = managed_definition(tool);
    // A public caller has no scheduler receipt. Require a stable request
    // identity to distinguish redelivery from an intentional second entry.
    let schema = &mut definition["inputSchema"];
    if !schema["properties"]["event_id"].is_null() {
        schema["properties"]["event_id"] =
            json!({"type":"string","format":"uuid","description":"Reuse this UUID on retries."});
        schema["required"]
            .as_array_mut()
            .expect("required fields")
            .push(json!("event_id"));
    }
    definition
}

pub(crate) fn managed_definition(tool: &Tool) -> Value {
    let read = is_read(&tool.name["project_".len()..]);
    json!({
        "name": tool.name, "description": tool.description,
        "inputSchema": INPUTS[tool.name],
        "outputSchema": {"type":"object", "additionalProperties":true},
        "annotations": {"readOnlyHint":read, "destructiveHint":!read,
                        "idempotentHint":read, "openWorldHint":false}
    })
}

pub(crate) async fn call(
    tx: &mut Tx<'_>,
    encryption: Option<&Encryption>,
    agent: i32,
    tool: &Tool,
    mut args: Value,
    operation: Option<Uuid>,
    approved_connection: Option<i32>,
) -> Result<Value, ApiError> {
    let public;
    let schema = if operation.is_none() {
        public = definition(tool);
        &public["inputSchema"]
    } else {
        &INPUTS[tool.name]
    };
    let validator = jsonschema::validator_for(schema).map_err(|_| ApiError::internal())?;
    if !validator.is_valid(&args) {
        return Err(invalid());
    }
    let action = tool.name.strip_prefix("project_").ok_or_else(invalid)?;
    let fields = args.as_object_mut().ok_or_else(invalid)?;
    fields.retain(|key, v| {
        !v.is_null() || key == "parent_id" && matches!(action, "preview" | "move")
    });
    if let Some(properties) = schema["properties"].as_object() {
        for (key, prop) in properties {
            if !prop["default"].is_null() {
                fields.entry(key).or_insert_with(|| prop["default"].clone());
            }
        }
    }
    if action == "edit" {
        let changes = fields.remove("fields").ok_or_else(invalid)?;
        fields.extend(changes.as_object().ok_or_else(invalid)?.clone());
    }
    if !is_read(action) && action != "configure" {
        if let Some(operation) = operation {
            fields.insert("event_id".into(), json!(operation));
        }
    }
    // A tool error is a successful JSON-RPC response. Roll back any partial
    // writes before the transport commits its authentication transaction.
    let mut savepoint = tx.begin().await?;
    let result = run(
        &mut savepoint,
        encryption,
        Caller::agent(agent, approved_connection),
        action,
        args,
    )
    .await;
    if result.is_ok() {
        savepoint.commit().await?;
    } else {
        savepoint.rollback().await?;
    }
    result
}

pub(super) async fn authorize(
    db: &mut Transaction<'_, Postgres>,
    agent_id: i32,
    action: &str,
    approved_connection: Option<i32>,
) -> Result<i32, ApiError> {
    native_capabilities::authorize_project(db, agent_id, action, approved_connection)
        .await
        .map_err(|_| denied())?;
    sqlx::query_scalar("SELECT user_id FROM agents WHERE id=$1 AND deleted_at IS NULL FOR SHARE")
        .bind(agent_id)
        .fetch_optional(&mut **db)
        .await?
        .ok_or_else(denied)
}

use crate::app::harness::contracts::InferenceError;

/// Rebuilt on each admitted inference, including after a lease change.
/// Only return data for the acting agent, never the human manager's view.
pub(crate) async fn context(
    tx: &mut Tx<'_>,
    agent: i32,
    work: Uuid,
) -> Result<Option<Value>, InferenceError> {
    let mut actor = Caller::agent(agent, None);
    if let Err(error) = actor.authorize(tx, "list", false).await {
        return if error.status().is_client_error() {
            Ok(None)
        } else {
            Err(InferenceError::Storage)
        };
    }
    let tasks: Value = sqlx::query_scalar(concat!(
        include_str!("acl.sql"),
        ", current_task AS (SELECT project_task_id AS id FROM work WHERE id=$4 AND agent_id=$2)
         SELECT coalesce(jsonb_agg(card),'[]'::jsonb) FROM (
            SELECT 'galaris://task/'||t.id AS uri, t.title, s.code AS status,t.due_date,
                c.id IS NOT NULL AS current
            FROM visible v JOIN project_tasks t USING(id)
            JOIN project_task_status s ON s.id=t.status_id
            LEFT JOIN current_task c ON c.id=t.id
            WHERE c.id IS NOT NULL OR (v.owned AND s.code <> 'CLOSED' AND t.archived_at IS NULL)
            ORDER BY c.id NULLS LAST,t.due_date,t.id LIMIT 6
         ) card"
    ))
    .bind(None::<i32>)
    .bind(agent)
    .bind(false)
    .bind(work)
    .fetch_one(&mut **tx)
    .await
    .map_err(|_| InferenceError::Storage)?;
    Ok(tasks
        .as_array()
        .is_some_and(|items| !items.is_empty())
        .then_some(tasks))
}

/// A later tool in the same conversation may have edited a task. Keep the
/// sealed observation only while the live projection still exposes its scope.
pub(crate) fn observation_visible(name: &str, observed: &Value, current: &Value) -> bool {
    fn visible(before: &Value, after: &Value) -> bool {
        before == after
            || (before["id"].is_number()
                && before["id"] == after["id"]
                && matches!((before["lock_version"].as_i64(), after["lock_version"].as_i64()),
                (Some(old), Some(new)) if old < new)
                && [
                    "sharing",
                    "report",
                    "ancestors",
                    "topics",
                    "relations",
                    "parent_id",
                    "project_id",
                ]
                .iter()
                .all(|field| before[*field] == after[*field]))
    }
    match name {
        "project_get" => visible(observed, current),
        "project_list" => match (observed["items"].as_array(), current["items"].as_array()) {
            (Some(old), Some(new)) => old
                .iter()
                .all(|item| new.iter().any(|row| visible(item, row))),
            _ => false,
        },
        _ => false,
    }
}

pub(crate) async fn verify_result(
    tx: &mut Tx<'_>,
    agent: i32,
    name: &str,
    result: &Value,
    approved_connection: Option<i32>,
) -> Result<(), InferenceError> {
    let mut actor = Caller::agent(agent, approved_connection);
    actor
        .authorize(
            tx,
            name.strip_prefix("project_")
                .ok_or(InferenceError::Forbidden)?,
            true,
        )
        .await
        .map_err(|_| InferenceError::Forbidden)?;
    if name == "project_configure" {
        return Ok(());
    }
    let id: i32 =
        serde_json::from_value(result["id"].clone()).map_err(|_| InferenceError::Forbidden)?;
    let allowed: bool = sqlx::query_scalar(concat!(
        include_str!("acl.sql"),
        " SELECT EXISTS(SELECT FROM visible WHERE id=$4)"
    ))
    .bind(None::<i32>)
    .bind(agent)
    .bind(false)
    .bind(id)
    .fetch_one(&mut **tx)
    .await
    .map_err(|_| InferenceError::Storage)?;
    allowed.then_some(()).ok_or(InferenceError::Forbidden)
}

/// Only direct, joint grants qualify for a prompt hint. The full inherited
/// tree remains available via the ordinary journalled project_list call.
pub(crate) const DISPATCH_TASKS: &str = "
    SELECT 'task', 'galaris://task/'||t.id, left(t.title,48), s.code, t.id IS NOT DISTINCT FROM src.task
    FROM src JOIN project_tasks t ON (t.id=src.task OR (NOT src.chat AND t.owner_agent_id=$1))
    JOIN project_task_status s ON s.id=t.status_id
    LEFT JOIN projects p ON p.id=t.project_id
    WHERE t.deleted_at IS NULL AND t.archived_at IS NULL AND (s.code<>'CLOSED' OR t.id=src.task)
      AND (t.project_id IS NULL OR (p.id IS NOT NULL AND p.deleted_at IS NULL))
      AND EXISTS (SELECT FROM share_effective_access e WHERE e.share_id=coalesce(p.share_id,t.share_id) AND e.agent_id=$1)
      AND EXISTS (SELECT FROM share_effective_access e WHERE e.share_id=coalesce(p.share_id,t.share_id) AND e.user_id=$2)
    ORDER BY 5 DESC,t.due_date,t.id LIMIT 4";
