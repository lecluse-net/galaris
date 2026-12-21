//! Single named wait on the current durable token. Both deliveries and
//! transitions lock the run before the occurrence.
use super::*;

pub(super) fn pending(node: &Node, name: &str, input: &Value) -> Option<Value> {
    let correlation = input["value"].as_str()?.trim();
    if input["type"] != "string" || correlation.is_empty() || correlation.chars().count() > 500 {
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
        "UPDATE public.process_node_runs SET status='waiting',started_at=clock_timestamp(),
        context=jsonb_set(context,'{pending_waits}',$2) WHERE id=$1",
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
        "UPDATE public.process_runs SET updated_at=clock_timestamp(),
        engine_metadata=jsonb_set(jsonb_set(engine_metadata,'{native}',$2),
            '{next_refresh_at}','\"infinity\"'::jsonb) WHERE id=$1",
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
        "SELECT EXISTS(SELECT FROM public.process_run_events
            WHERE run_id=$1 AND event_id=$2 AND source='native'
            AND event_type='run.signal.received' AND payload=$3)",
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
    let Some(seconds) = branch["seconds"].as_i64() else {
        return arm(db, run, node, native, pending).await;
    };
    let due: chrono::DateTime<chrono::Utc> =
        sqlx::query_scalar("SELECT clock_timestamp()+$1::bigint*interval '1 second'")
            .bind(seconds)
            .fetch_one(&mut *db)
            .await?;
    pending[0]["due_at"] = json!(due);
    arm(db, run, node, native, pending).await?;
    native["wait_refresh_at"] = json!(due);
    native["decision_poll_after"] = json!(due);
    sqlx::query(
        "UPDATE public.process_runs SET engine_metadata=jsonb_set(
      jsonb_set(engine_metadata,'{native}',$2),'{next_refresh_at}',$3) WHERE id=$1",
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
        "SELECT EXISTS(SELECT FROM public.process_signal_deliveries d
        JOIN public.process_node_runs n ON n.id=d.target_occurrence_id
        WHERE n.id=$1 AND d.settled_at IS NULL
          AND d.emitted_at<(n.context#>>'{pending_waits,0,due_at}')::timestamptz)",
    )
    .bind(node)
    .fetch_one(db)
    .await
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
        "UPDATE public.process_node_runs SET status='cancelled',finished_at=clock_timestamp(),
        context=context-'pending_waits' WHERE id=$1",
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
        "UPDATE public.process_runs SET updated_at=clock_timestamp(),
        engine_metadata=jsonb_set(engine_metadata,'{native}',$2) WHERE id=$1",
    )
    .bind(run)
    .bind(native.clone())
    .execute(&mut *db)
    .await?;
    realtime::updated(db, run, Status::Running).await?;
    Ok(Next::Ready)
}
