//! Native tools share the API transaction rules. A visible MCP token cannot
//! approve an operation or supply an alternate identity.
use super::{Caller, Tx, invalid, is_read, run};
use crate::{
    app::services::native_capabilities::Tool,
    core::{http::ApiError, params::crypto::Encryption},
};
use serde_json::{Value, json};
use sqlx::Acquire;
use std::{collections::BTreeMap, sync::LazyLock};
use tokio::sync::OnceCell;
use uuid::Uuid;

// Keys come only from the embedded catalogue. Compile each distinct contract
// on first use and share it across callers, never their arguments or grants.
struct Input {
    schema: Value,
    managed: OnceCell<jsonschema::Validator>,
    public: OnceCell<jsonschema::Validator>,
}

static INPUTS: LazyLock<BTreeMap<String, Input>> = LazyLock::new(|| {
    serde_json::from_str::<BTreeMap<String, Value>>(include_str!("inputs.json"))
        .expect("project tool contracts")
        .into_iter()
        .map(|(name, schema)| (name, Input { schema, managed: OnceCell::new(), public: OnceCell::new() }))
        .collect()
});

impl Input {
    async fn validator(&self, tool: &Tool, public: bool) -> Result<&jsonschema::Validator, ApiError> {
        let distinct = public && !self.schema["properties"]["event_id"].is_null();
        let cell = if distinct { &self.public } else { &self.managed };
        cell.get_or_try_init(|| async {
            if distinct {
                jsonschema::validator_for(&definition(tool)["inputSchema"]).map_err(|_| ApiError::internal())
            } else {
                jsonschema::validator_for(&self.schema).map_err(|_| ApiError::internal())
            }
        }).await
    }
}

#[cfg(test)]
#[tokio::test]
async fn project_public_and_managed_calls_keep_separate_event_requirements() {
    let tool = crate::app::services::native_capabilities::PROJECT
        .iter()
        .find(|tool| tool.name == "project_create")
        .unwrap();
    let input = &INPUTS[tool.name];
    let draft = json!({"title":"Release checks"});
    let (managed, public) = tokio::join!(input.validator(tool, false), input.validator(tool, true));
    assert!(managed.unwrap().is_valid(&draft));
    assert!(!public.unwrap().is_valid(&draft));
    let tracked = json!({"title":"Release checks", "event_id":Uuid::new_v4()});
    assert!(input.validator(tool, true).await.unwrap().is_valid(&tracked));
    assert!(input.validator(tool, false).await.unwrap().is_valid(&draft));
}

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
        "inputSchema": INPUTS[tool.name].schema,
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
    let input = INPUTS.get(tool.name).ok_or_else(invalid)?;
    let schema = &input.schema;
    let validator = input.validator(tool, operation.is_none()).await?;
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
        let Some(Value::Object(changes)) = fields.remove("fields") else { return Err(invalid()) };
        fields.extend(changes);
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

use crate::app::harness::contracts::InferenceError;

/// Rebuilt on each admitted inference, including after a lease change.
/// Only return data for the acting agent, never the human manager's view.
pub(crate) async fn context(
    tx: &mut Tx<'_>,
    agent: i32,
    work: Uuid,
) -> Result<Option<Value>, InferenceError> {
    match super::read::work_context(tx, agent, work).await {
        Ok(tasks) => Ok(tasks),
        Err(error) if error.status().is_client_error() => Ok(None),
        Err(_) => Err(InferenceError::Storage),
    }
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
    super::read::access(tx, &actor, id)
        .await
        .map_err(|_| InferenceError::Storage)?
        .map(|_| ())
        .ok_or(InferenceError::Forbidden)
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
