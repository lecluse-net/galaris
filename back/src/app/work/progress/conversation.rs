//! Bounded Work projections for a live Chat turn. Discovery stays in the
//! current room. An exact URI may name another Work visible to this agent.
use super::*;
use crate::app::{mcp::native::ToolReceipt, work::native_read};

pub(crate) fn schema(list: bool) -> Value {
    if list {
        json!({"type":"object","additionalProperties":false,"properties":{
            "active_only":{"type":"boolean","default":false},
            "limit":{"type":"integer","default":10}
        }})
    } else {
        json!({"type":"object","additionalProperties":false,"properties":{
            "work_id":{"type":"string"}
        },"required":["work_id"]})
    }
}

pub(crate) async fn scope(
    tx: &mut Tx<'_>,
    agent: i32,
    connection: i32,
) -> Result<String, InferenceError> {
    let active = sqlx::query_scalar::<_, bool>(
        "SELECT true FROM connections c JOIN services s ON s.id=c.service_id
         WHERE c.id=$1 AND c.agent_id=$2 AND c.active AND s.code='work' FOR SHARE OF c,s",
    )
    .bind(connection)
    .bind(agent)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|_| InferenceError::Storage)?;
    if active != Some(true) {
        return Err(InferenceError::Forbidden);
    }
    let scope = sqlx::query_scalar::<_, Option<String>>(
        "SELECT param_value FROM connection_params WHERE connection_id=$1
           AND param_name='services.management_scope' FOR SHARE",
    )
    .bind(connection)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|_| InferenceError::Storage)?
    .flatten()
    .unwrap_or_else(|| "personal".into());
    matches!(scope.as_str(), "personal" | "team" | "all")
        .then_some(scope)
        .ok_or(InferenceError::Forbidden)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Filters {
    #[serde(default)]
    active_only: bool,
    #[serde(default = "default_limit")]
    limit: i64,
}

fn default_limit() -> i64 {
    10
}

fn identifier(input: &Value) -> Option<Uuid> {
    let text = input.as_str()?.trim();
    Uuid::parse_str(text.strip_prefix("galaris://work/").unwrap_or(text)).ok()
}

/// Revisions originate only from tool receipts already verified by the
/// caller in this turn. No objective, model text or argument is evidence.
pub(crate) fn observed_revision(receipts: &[ToolReceipt], work: Uuid) -> Option<i32> {
    for receipt in receipts.iter().rev() {
        if receipt.rejected || !matches!(receipt.call.tool_name.as_str(), "work_get" | "work_list")
        {
            continue;
        }
        let result = serde_json::from_str::<Value>(receipt.content.as_str()?).ok()?;
        for entry in result
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or(std::slice::from_ref(&result))
        {
            if entry["id"] == json!(work)
                && entry["resource_uri"] == format!("galaris://work/{work}")
            {
                return i32::try_from(entry["revision"].as_i64()?).ok();
            }
        }
    }
    None
}

/// Reauthorize exactly the IDs in a sealed read. An authorized update
/// can change ordering, revision and active status in the same model turn.
pub(crate) async fn verify(
    tx: &mut Tx<'_>,
    agent: i32,
    connection: i32,
    room: Uuid,
    list: bool,
    arguments: &Map<String, Value>,
    result: &Value,
) -> Result<(), InferenceError> {
    let denied = InferenceError::Forbidden;
    let snapshot: Value =
        serde_json::from_str(result.as_str().ok_or(denied)?).map_err(|_| denied)?;
    let entries = if list {
        snapshot
            .as_array()
            .filter(|v| v.len() <= 20)
            .ok_or(denied)?
            .as_slice()
    } else {
        std::slice::from_ref(&snapshot)
    };
    let mut ids = Vec::new();
    for row in entries {
        let id = identifier(&row["id"]).ok_or(denied)?;
        if row["resource_uri"] != format!("galaris://work/{id}") || ids.contains(&id) {
            return Err(denied);
        }
        ids.push(id);
    }
    let exact = if list {
        None
    } else {
        Some(
            arguments
                .get("work_id")
                .and_then(identifier)
                .ok_or(denied)?,
        )
    };
    let current: Vec<Uuid> = sqlx::query_scalar(include_str!("conversation.sql"))
        .bind(agent)
        .bind(scope(tx, agent, connection).await?)
        .bind(room)
        .bind(exact)
        .bind(false)
        .bind(20_i64)
        .bind(0_i32)
        .bind(0_i64)
        .bind(&ids)
        .fetch_all(&mut **tx)
        .await
        .map_err(|_| InferenceError::Storage)?;
    (current.len() == ids.len()).then_some(()).ok_or(denied)
}

pub(crate) async fn read(
    tx: &mut Tx<'_>,
    agent: i32,
    connection: i32,
    room: Uuid,
    list: bool,
    arguments: &Map<String, Value>,
) -> Result<Value, InferenceError> {
    let invalid = InferenceError::InvalidRequest("Invalid work query");
    let (id, active, limit) = if list {
        let filters =
            Filters::deserialize(Value::Object(arguments.clone())).map_err(|_| invalid)?;
        (None, filters.active_only, filters.limit.clamp(1, 20))
    } else {
        let id = arguments
            .get("work_id")
            .and_then(identifier)
            .filter(|_| arguments.len() == 1)
            .ok_or(invalid)?;
        (Some(id), false, 1)
    };
    let scope = scope(tx, agent, connection).await?;
    let mut rows: Vec<(Uuid, i32, Value)> = sqlx::query_as(include_str!("conversation.sql"))
        .bind(agent)
        .bind(scope)
        .bind(room)
        .bind(id)
        .bind(active)
        .bind(limit)
        .bind(if list { 500 } else { 2000 })
        .bind(if list { 10_i64 } else { 25 })
        .bind(None::<Vec<Uuid>>)
        .fetch_all(&mut **tx)
        .await
        .map_err(|_| InferenceError::Storage)?;
    // The Work rows and their exact owners were authorized and locked by
    // the query. Batch the activity reads without expanding the ID set.
    let mut owners = std::collections::BTreeMap::<i32, Vec<Uuid>>::new();
    for (id, owner, _) in &rows {
        owners.entry(*owner).or_default().push(*id)
    }
    for (user, ids) in owners {
        let activity = native_read::activity(
            tx,
            native_read::Scope {
                user,
                global: false,
            },
            &ids,
        )
        .await
        .map_err(|_| InferenceError::Storage)?;
        for (id, owner, row) in &mut rows {
            if *owner != user {
                continue;
            }
            let current = activity
                .iter()
                .find(|a| a["work_id"] == json!(id))
                .ok_or(InferenceError::Forbidden)?;
            for (key, value) in current["operational"]
                .as_object()
                .ok_or(InferenceError::Storage)?
            {
                row[key] = value.clone();
            }
            row["amendable"] = row
                .as_object_mut()
                .and_then(|o| o.remove("_can_amend"))
                .unwrap_or(Value::Bool(false));
            if list {
                row["conversation_scope_match"] = json!(true);
                row["progress"] = Value::Null;
                row.as_object_mut()
                    .ok_or(InferenceError::Storage)?
                    .remove("result");
            } else {
                row["progress"] = match super::read::plan_progress(tx, *id).await? {
                    Some(progress) => progress,
                    None => Plan::read(row["progress"].take())
                        .ok()
                        .map(|plan| plan.progress())
                        .unwrap_or_default(),
                };
            }
        }
    }
    let mut values = rows.into_iter().map(|(_, _, row)| row);
    let result = if list {
        Value::Array(values.collect())
    } else {
        values
            .next()
            .ok_or(InferenceError::InvalidRequest("Work unavailable"))?
    };
    Ok(Value::String(result.to_string()))
}
