//! Named signals for a single armed wait. Composite, timer-racing and scoped
//! subscriptions require the full event arbiter and cannot be settled here.
use super::*;
use sqlx::Row;

fn parse(args: &Value) -> Result<(Uuid, String, Value), InferenceError> {
    let id = run_id(&args["run_id"])?;
    let key = args["event_id"]
        .as_str()
        .and_then(|s| Uuid::parse_str(s).ok())
        .ok_or(INVALID)?;
    let name = args["name"]
        .as_str()
        .filter(|s| {
            s.len() <= 100
                && s.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
        })
        .ok_or(INVALID)?;
    let correlation = args["correlation"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.chars().count() <= 500 && !s.contains('\0'))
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
) -> Result<Value, InferenceError> {
    let (id, key, event) = parse(args)?;
    let (version, status, native): (i32, String, Value) = sqlx::query_as(
        "SELECT d.lock_version,r.status,
 coalesce(r.engine_metadata->'native','{}'::jsonb) FROM public.process_runs r
 JOIN public.process_definitions d ON d.id=r.process_id
 WHERE r.id=$1 AND d.agent_id=$2 AND d.code IS NOT NULL AND d.deleted_at IS NULL
 AND r.engine_code='galaris' AND r.deleted_at IS NULL FOR UPDATE OF r NOWAIT FOR SHARE OF d NOWAIT",
    )
    .bind(id)
    .bind(agent)
    .fetch_optional(&mut **tx)
    .await
    .map_err(database)?
    .ok_or(DENIED)?;
    let prior:Option<Value>=sqlx::query_scalar("SELECT payload FROM public.process_run_events WHERE run_id=$1 AND event_id=$2 AND event_type='run.signal.received' FOR SHARE")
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
        "SELECT id,context->'pending_waits' AS waits,context ? 'wake_receipt' AS received,
 context ? 'parallel_correlation' AS is_parallel FROM public.process_node_runs
 WHERE run_id=$1 AND status='waiting' AND context ? 'pending_waits' LIMIT 2 FOR UPDATE NOWAIT",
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
) -> Result<Value, InferenceError> {
    if before["existing"].is_object() {
        return Ok(before["existing"].clone());
    }
    let (run, key, event) = parse(args)?;
    let oid = run_id(&before["occurrence"])?;
    let wait = &before["wait"];
    let receipt = json!({"run_id":run,"occurrence_id":oid,"node_key":wait["node_key"]});
    let wake = json!({"kind":"event","node_key":wait["node_key"],"flow":wait["flow"],"at":Utc::now(),"event":event});
    let affected = sqlx::query(
        "UPDATE public.process_node_runs SET context=jsonb_set(context,'{wake_receipt}',$3)
 WHERE id=$1 AND run_id=$2 AND status='waiting' AND NOT context ? 'wake_receipt'",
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
    sqlx::query("UPDATE public.process_runs SET engine_metadata=jsonb_set(engine_metadata #- '{native,wait_refresh_at}','{next_refresh_at}','null'::jsonb)
 WHERE id=$1 AND engine_metadata#>>'{native,wait_refresh_at}' IS NOT NULL").bind(run).execute(&mut **tx).await.map_err(database)?;
    sqlx::query(
        "INSERT INTO public.process_run_events(run_id,event_id,source,event_type,payload)
 VALUES($1,$2,'native','run.signal.received',$3)",
    )
    .bind(run)
    .bind(key)
    .bind(json!({"event":event,"receipt":receipt}))
    .execute(&mut **tx)
    .await
    .map_err(database)?;
    crate::core::websocket::notify(tx, "process.wake", None, serde_json::Value::Null)
        .await.map_err(database)?;
    Ok(receipt)
}
