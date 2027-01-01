//! Named signals for a single armed wait. Composite, timer-racing and scoped
//! subscriptions require the full event arbiter and cannot be settled here.
use crate::app::process::persistence::mcp as statements;
use super::*;
use sqlx::Row;

fn parse(args: &Value) -> Result<(Uuid, String, Value), CapabilityError> {
    let id = run_id(&args["run_id"])?;
    let key = args["event_id"]
        .as_str()
        .and_then(|s| Uuid::parse_str(s).ok())
        .ok_or(INVALID)?;
    let name = args["name"]
        .as_str()
        .filter(|s| crate::app::process::run_events::identifier(s, false))
        .ok_or(INVALID)?;
    let correlation = args["correlation"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.contains('\0'))
        .ok_or(INVALID)?;
    Ok((
        id,
        format!("signal:{key}"),
        json!({"event_id":key,"name":name,"correlation":correlation}),
    ))
}
pub(super) async fn snapshot(
    tx: &mut Tx<'_>,
    agent: i32,
    args: &Value,
) -> Result<Value, CapabilityError> {
    let (id, key, event) = parse(args)?;
    let (version, status, native): (i32, String, Value) = sqlx::query_as(
        statements::SNAPSHOT_SELECT_RUNS_3,
    )
    .bind(id)
    .bind(agent)
    .fetch_optional(&mut **tx)
    .await
    .map_err(database)?
    .ok_or(DENIED)?;
    let prior:Option<Value>=sqlx::query_scalar(statements::SNAPSHOT_SELECT_RUN_EVENTS)
 .bind(id).bind(&key).fetch_optional(&mut **tx).await.map_err(database)?;
    if let Some(previous) = prior {
        if previous["event"] != event || previous["receipt"]["run_id"] != id.to_string() {
            return Err(DENIED);
        }
        return Ok(json!({"eligible":true,"version":version,"existing":previous["receipt"]}));
    }
    if !matches!(status.as_str(), "waiting" | "running")
        || native["cancel_requested"] == true
        || !matches!(
            native["status"].as_str(),
            None | Some("waiting" | "running" | "active")
        )
        || !(native["scope_messages"].is_null() || native["scope_messages"] == json!([]))
    {
        return Err(DENIED);
    }
    let waits = sqlx::query(
        statements::SNAPSHOT_SELECT_NODE_RUNS,
    )
    .bind(id)
    .fetch_all(&mut **tx)
    .await
    .map_err(database)?;
    let [occurrence] = waits.as_slice() else {
        return Err(DENIED);
    };
    let oid: Uuid = occurrence.get("id");
    let pending: Value = occurrence.get("waits");
    let [wait] = pending.as_array().ok_or(DENIED)?.as_slice() else {
        return Err(DENIED);
    };
    if occurrence.get::<bool, _>("received")
        || occurrence.get::<bool, _>("is_parallel")
        || wait["name"] != event["name"]
        || wait["correlation"] != event["correlation"]
        || !wait["node_key"].is_string()
        || !(wait["flow"].is_null() || wait["flow"].is_string())
        || wait["parallel_multiple"] == true
        || [
            "signal_ref",
            "completion_activity",
            "message_ref",
            "trigger",
            "payload_type",
            "payload_item",
            "due_at",
        ]
        .iter()
        .any(|k| !wait[*k].is_null())
    {
        return Err(DENIED);
    }
    Ok(json!({"eligible":true,"version":version,"status":status,"occurrence":oid,"wait":wait}))
}

pub(super) async fn apply(
    tx: &mut Tx<'_>,
    args: &Value,
    before: &Value,
) -> Result<Value, CapabilityError> {
    if before["existing"].is_object() {
        return Ok(before["existing"].clone());
    }
    let (run, key, event) = parse(args)?;
    let oid = run_id(&before["occurrence"])?;
    let wait = &before["wait"];
    let receipt = json!({"run_id":run,"occurrence_id":oid,"node_key":wait["node_key"]});
    let wake = json!({"kind":"event","node_key":wait["node_key"],"flow":wait["flow"],"at":Utc::now(),"event":event});
    let affected = sqlx::query(
        statements::APPLY_UPDATE_NODE_RUNS,
    )
    .bind(oid)
    .bind(run)
    .bind(wake)
    .execute(&mut **tx)
    .await
    .map_err(database)?
    .rows_affected();
    if affected != 1 {
        return Err(DENIED);
    }
    sqlx::query(statements::APPLY_UPDATE_RUNS_2).bind(run).execute(&mut **tx).await.map_err(database)?;
    sqlx::query(
        statements::APPLY_INSERT_RUN_EVENTS,
    )
    .bind(run)
    .bind(key)
    .bind(json!({"event":event,"receipt":receipt}))
    .execute(&mut **tx)
    .await
    .map_err(database)?;
    crate::core::websocket::notify(tx, "process.wake", None, json!({"id":run}))
        .await.map_err(database)?;
    Ok(receipt)
}
