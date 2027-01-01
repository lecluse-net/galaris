//! Single named wait on the current durable token. Both deliveries and
//! transitions lock the run before the occurrence.
use crate::app::process::persistence::scheduled_worker as statements;
use super::*;

pub(super) fn pending(node: &Node, name: &str, input: &Value) -> Option<Value> {
    let correlation = input["value"].as_str()?.trim();
    if input["type"] != "string" || correlation.is_empty() {
        return None;
    }
    Some(
        json!([{"node_key":node.node_key,"name":name,"correlation":correlation,
        "due_at":null,"flow":null}]),
    )
}

pub(super) async fn arm(
    db: &mut PgConnection,
    run: Uuid,
    node: &Node,
    native: &mut Value,
    pending: Value,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        statements::ARM_UPDATE_NODE_RUNS_3,
    )
    .bind(node.id)
    .bind(pending)
    .execute(&mut *db)
    .await?;
    if let Some(fields) = native.as_object_mut() {
        fields.remove("lease");
        fields.remove("lease_until");
        fields.remove("decision_poll_after");
    }
    // A delivery clears this marker in the same commit as the wake receipt.
    native["wait_refresh_at"] = json!("infinity");
    sqlx::query(
        statements::ARM_UPDATE_RUNS_2,
    )
    .bind(run)
    .bind(&*native)
    .execute(&mut *db)
    .await?;
    realtime::updated(db, run, Status::Running).await
}

pub(super) async fn consume(
    db: &mut PgConnection,
    run: Uuid,
    node: &Node,
    pending: &Value,
) -> Result<Option<Value>, sqlx::Error> {
    let wake = &node.context["wake_receipt"];
    let event = &wake["event"];
    let Some(id) = event["event_id"]
        .as_str()
        .and_then(|s| Uuid::parse_str(s).ok())
    else {
        return Ok(None);
    };
    if !node.started
        || !node.waiting
        || node.context["pending_waits"] != *pending
        || wake["kind"] != "event"
        || wake["node_key"] != node.node_key
        || !wake["flow"].is_null()
        || !wake["trigger"].is_null()
        || !wake["triggers"].is_null()
        || wake["at"]
            .as_str()
            .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
            .is_none()
        || *event
            != if pending[0]["signal_ref"].is_object() {
                json!({"event_id":id,"signal_ref":pending[0]["signal_ref"]})
            } else {
                json!({"event_id":id,"name":pending[0]["name"],"correlation":pending[0]["correlation"]})
            }
    {
        return Ok(None);
    }
    let receipt = json!({"run_id":run,"occurrence_id":node.id,"node_key":node.node_key});
    let recorded: bool = sqlx::query_scalar(
        statements::CONSUME_SELECT_RUN_EVENTS,
    )
    .bind(run)
    .bind(format!("signal:{id}"))
    .bind(json!({"event":event,"receipt":receipt}))
    .fetch_one(db)
    .await?;
    Ok(recorded
        .then(|| json!({"kind":"event","node_key":node.node_key,"at":wake["at"],"event":event})))
}

pub(super) async fn arm_signal(
    db: &mut PgConnection,
    run: Uuid,
    node: &Node,
    native: &mut Value,
    mut pending: Value,
    branch: &Value,
) -> Result<(), sqlx::Error> {
    if !branch.is_object() {
        return arm(db, run, node, native, pending).await;
    }
    // Older launch snapshots contain only the integer delay.
    let config = if branch["duration"].is_object() {
        branch["duration"].clone()
    } else {
        json!({"delay_seconds":branch["seconds"]})
    };
    let now = sqlx::query_scalar(statements::ARM_SIGNAL_SELECT)
        .fetch_one(&mut *db)
        .await?;
    use super::super::bpmn_linear_compiler::timers;
    let Some(timers::Deadline::At(due)) = serde_json::from_value(config)
        .ok()
        .and_then(|config| timers::due(&config, &Value::Null, now))
    else {
        fail(db, run, "invalid_timer_deadline").await?;
        return Ok(());
    };
    pending[0]["due_at"] = json!(due);
    arm(db, run, node, native, pending).await?;
    native["wait_refresh_at"] = json!(due);
    native["decision_poll_after"] = json!(due);
    sqlx::query(
        statements::ARM_SIGNAL_UPDATE_RUNS,
    )
    .bind(run)
    .bind(&*native)
    .bind(json!(due))
    .execute(db)
    .await?;
    Ok(())
}

pub(super) async fn preceding_signal(
    db: &mut PgConnection,
    node: Uuid,
) -> Result<bool, sqlx::Error> {
    // A broadcast recorded before expiry wins, even if delivery was delayed.
    sqlx::query_scalar(
        statements::PRECEDING_SIGNAL_SELECT_SIGNAL_DELIVERIES,
    )
    .bind(node)
    .fetch_one(db)
    .await
}

/// The run lock serializes new arrivals with consumption. The event journal
/// is the queue, so the waiting node only stores two monotonically advancing
/// positions, regardless of how many signals arrived during a pause.
pub(super) async fn repeat_signal(
    db: &mut PgConnection,
    run: Uuid,
    node: &Node,
    native: &mut Value,
    pending: &Value,
    branch: &Value,
) -> Result<Next, sqlx::Error> {
    let (Some(handler), Some(target), Some(flow), Some(last)) = (
        branch["handler"].as_str(),
        branch["target"].as_str(),
        branch["flow"].as_str(),
        node.context["signal_tail"].as_i64(),
    ) else {
        return fail(db, run, "invalid_signal_handler").await;
    };
    let cursor = node.context["signal_cursor"].as_i64().unwrap_or_default();
    if !node.started || !node.waiting || node.context["pending_waits"] != *pending {
        return fail(db, run, "invalid_event_receipt").await;
    }
    let receipt = json!({"run_id":run,"occurrence_id":node.id,"node_key":node.node_key});
    let next: Option<(i64, Value)> = sqlx::query_as(
        statements::REPEAT_SIGNAL_SELECT_RUN_EVENTS,
    )
    .bind(run)
    .bind(cursor)
    .bind(last)
    .bind(receipt)
    .fetch_optional(&mut *db)
    .await?;
    let Some((id, payload)) = next else {
        return fail(db, run, "invalid_event_receipt").await;
    };
    if payload["event"]["signal_ref"] != pending[0]["signal_ref"]
        || !payload["received_at"].is_string()
    {
        return fail(db, run, "invalid_event_receipt").await;
    }
    let mut order = native["frontier_sequence"]
        .as_i64()
        .unwrap_or(node.admission_order)
        .max(node.admission_order);
    let at = &payload["received_at"];
    let predecessor = super::timer_cycle::complete(
        db,
        run,
        handler,
        &mut order,
        json!({"token_predecessors":[node.id],"signal":payload["event"],"received_at":at}),
    )
    .await?;
    super::timer_cycle::complete(
        db,
        run,
        target,
        &mut order,
        json!({"token_predecessors":[predecessor],"incoming_flow":flow}),
    )
    .await?;
    native["frontier_sequence"] = json!(order);
    native["sequence"] = json!(
        native["sequence"]
            .as_i64()
            .unwrap_or_default()
            .saturating_add(2)
    );
    if native["step_pending"] == true {
        native["step_pending"] = json!(false);
        native["paused"] = json!(true);
    }
    let more = id < last;
    let due = &pending[0]["due_at"];
    if !more {
        native["wait_refresh_at"] = due.clone();
        native["decision_poll_after"] = due.clone();
    }
    sqlx::query(
        statements::REPEAT_SIGNAL_UPDATE_NODE_RUNS,
    )
    .bind(node.id)
    .bind(id)
    .execute(&mut *db)
    .await?;
    sqlx::query(statements::REPEAT_SIGNAL_UPDATE_RUNS)
        .bind(run).bind(&*native).bind(if more { &Value::Null } else { due })
        .execute(&mut *db).await?;
    realtime::updated(db, run, Status::Running).await?;
    Ok(if more { Next::Ready } else { Next::Release })
}

pub(super) async fn interrupt(
    db: &mut PgConnection,
    run: Uuid,
    node: &Node,
    native: &mut Value,
    branch: &Value,
    output: Value,
) -> Result<Next, sqlx::Error> {
    let Some(handler) = branch["handler"].as_str() else {
        return fail(db, run, "invalid_signal_handler").await;
    };
    sqlx::query(
        statements::INTERRUPT_UPDATE_NODE_RUNS,
    )
    .bind(node.id)
    .execute(&mut *db)
    .await?;
    event(
        db,
        run,
        &format!("node:{}:cancelled", node.id),
        "native",
        "node.cancelled",
        json!({"node":node.node_key,"occurrence":node.id,"cause":output}),
    )
    .await?;
    enqueue(db, run, handler, node.admission_order + 1, None).await?;
    native["frontier_sequence"] = json!(node.admission_order + 1);
    native["sequence"] = json!(native["sequence"].as_i64().unwrap_or_default() + 1);
    if native["step_pending"] == true {
        native["step_pending"] = json!(false);
        native["paused"] = json!(true);
    }
    sqlx::query(
        statements::INTERRUPT_UPDATE_RUNS,
    )
    .bind(run)
    .bind(native.clone())
    .execute(&mut *db)
    .await?;
    realtime::updated(db, run, Status::Running).await?;
    Ok(Next::Ready)
}
