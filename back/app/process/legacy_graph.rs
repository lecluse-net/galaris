//! Advance a linear v2 REST path in the transaction integrating the external
//! receipt. Only the dispatcher can send the next committed request.
use super::{
    realtime::{self, Status},
    scheduled_admission::event,
};
use serde_json::{Value, json};
use sqlx::PgConnection;
use uuid::Uuid;
mod profile;
pub(super) use profile::{executor, rest_config};
#[cfg(test)]
#[path = "tests/legacy_graph/mod.rs"]
mod tests;
#[cfg(test)]
pub(super) use tests::fixture;

#[derive(sqlx::FromRow)]
struct Current {
    id: Uuid,
    node_key: String,
    resume_key: Option<String>,
    work_tail: bool,
    prior: Vec<String>,
    context: Value,
    graph: Value,
    data: Value,
    data_revision: i32,
    launcher_agent_id: i32,
    execution_state: Value,
    native: Value,
    status: String,
    receipt: Option<Value>,
    finished: bool,
    stopping: bool,
}

async fn lock(
    db: &mut PgConnection,
    run: Uuid,
    attempt: Uuid,
) -> Result<Option<Current>, sqlx::Error> {
    let row = sqlx::query_as::<_, Current>(include_str!("legacy_graph/lock.sql"))
        .bind(run)
        .bind(attempt)
        .fetch_optional(db)
        .await?;
    Ok(row.filter(|r| {
        let state = &r.native;
        (r.stopping
            || (state.get("paused").is_none_or(|v| v == false)
                && state
                    .get("breakpoints")
                    .is_none_or(|v| v.as_array().is_some_and(Vec::is_empty))
                && state.get("step_pending").is_none_or(|v| v == false)
                && state["step_root"].is_null()
                && state.get("cancel_requested").is_none_or(|v| v == false)))
            && state.get("failure").is_none_or(|v| v == false)
            && [
                "scope_messages",
                "scope_timers",
                "end_results",
                "scope_parallel_starts",
            ]
            .iter()
            .all(|key| state.get(*key).is_none())
            && r.execution_state["data_initialized"] == true
    }))
}

pub(super) async fn eligible(
    db: &mut PgConnection,
    run: Uuid,
    attempt: Uuid,
) -> Result<bool, sqlx::Error> {
    Ok(lock(db, run, attempt).await?.is_some_and(|r| {
        !r.stopping
            && !r.finished
            && r.status == "rest_ready"
            && r.execution_state["integrations"]
                .get(format!("activity:{}", r.id))
                .is_none()
            && profile::profile(&r).is_some()
    }))
}

fn end_output(row: &Current, profile: &profile::Profile<'_>) -> Option<Value> {
    let command = format!("activity:{}", row.id);
    let digest = row.execution_state["integrations"][&command].as_str()?;
    let revision = row.execution_state["integration_results"][&command]["revision"].as_i64()?;
    if digest.len() != 64
        || !digest.bytes().all(|c| c.is_ascii_hexdigit())
        || !(1..=i64::from(row.data_revision)).contains(&revision)
    {
        return None;
    }
    for (name, value) in row.receipt.as_ref()?.as_object()? {
        if !profile.writes.contains(&name.as_str()) || row.data.get(name) != Some(value) {
            return None;
        }
    }
    let mut output = json!({});
    for &name in &profile.outputs {
        if let Some(value) = row.data.get(name) {
            output[name] = value.clone();
        }
    }
    Some(output)
}

/// Caller holds the transaction containing the attempt and any variable
/// updates. A false return means the marking is not ours: roll it back.
pub(super) async fn finish(
    db: &mut PgConnection,
    run: Uuid,
    attempt: Uuid,
    error: Option<&str>,
) -> Result<bool, sqlx::Error> {
    let Some(row) = lock(db, run, attempt).await? else {
        return Ok(false);
    };
    let Some(plan) = profile::profile(&row) else {
        return Ok(false);
    };
    let mut native = row.native.clone();
    let state = native
        .as_object_mut()
        .expect("native schema checked under lock");
    for key in ["lease", "lease_until", "wait_refresh_at"] {
        state.remove(key);
    }
    let mut output = None;
    let mut error_code = None;
    let mut message = None;
    let (status, node_status, notification) = match (row.status.as_str(), error) {
        ("started", Some("effect_outcome_unknown")) if !row.finished => {
            // A lease expiry cannot prove that a request did not reach the
            // provider. Keep the original started receipt for reconciliation.
            native["cancel_requested"] = json!(true);
            native["paused"] = json!(true);
            native["failure"] = json!(true);
            error_code = error;
            message = Some("REST outcome is unknown. Reconcile before retrying.".to_owned());
            ("cancelling", "unknown", Status::Cancelling)
        }
        ("cancelled" | "failed" | "returned" | "completed", _) if row.stopping => {
            native["cancel_requested"] = json!(true);
            ("cancelled", "cancelled", Status::Cancelled)
        }
        ("completed", None) if row.finished => {
            let Some(result) = end_output(&row, &plan) else {
                return Ok(false);
            };
            let end = Uuid::new_v4();
            let mut context = row.context.clone();
            let Some(map) = context.as_object_mut() else {
                return Ok(false);
            };
            for key in [
                "data_predecessors",
                "integration_baseline",
                "input_files",
                "output_files",
                "preparation_snapshot",
                "boundary_events_armed",
                "boundary_timers_armed",
            ] {
                map.remove(key);
            }
            let mut values = context["values"].clone();
            if !values.is_object() || !values["results"].is_object() {
                return Ok(false);
            }
            if let Some(files) = row.context["output_files"].as_array() {
                let mut existing = values["files"].as_array().cloned().unwrap_or_default();
                for file in files {
                    if !existing.contains(file) {
                        existing.push(file.clone());
                    }
                }
                values["files"] = Value::Array(existing);
            }
            values["data"] = row.data.clone();
            values["output"] = json!(row.receipt);
            values["results"][&row.node_key] = json!(row.receipt);
            context["values"] = values;
            context["incoming_flow"] = json!(plan.flow);
            context["token_predecessors"] = json!([row.id]);
            let sources = plan
                .outputs
                .iter()
                .filter_map(|&k| row.execution_state["data_writers"][k].as_str())
                .collect::<std::collections::BTreeSet<_>>();
            if !sources.is_empty() {
                context["data_predecessors"] = json!(sources);
            }
            let order = row.prior.len() as i32 + 2;
            if let Some(task) = plan.next {
                if task["kind"] == "task" {
                    return handoff(db, run, &row, task, order, context).await;
                }
                return enqueue_next(db, run, &row, task, order, context).await;
            }
            sqlx::query("INSERT INTO public.process_node_runs
                (id,run_id,node_key,occurrence,admission_order,status,context,output,started_at,finished_at)
                VALUES($1,$2,$3,$1::uuid::text,$6,'success',$4,$5,clock_timestamp(),clock_timestamp())")
                .bind(end).bind(run).bind(plan.end).bind(context).bind(&result).bind(order).execute(&mut *db).await?;
            native["frontier_sequence"] = json!(order);
            native["end_output_names"] = json!(plan.outputs);
            native["end_results"] = json!({(end.to_string()):result});
            native["output"] = result.clone();
            output = Some(result);
            ("success", "success", Status::Success)
        }
        ("returned", Some("rest_http_error")) => {
            let Some(status) = row
                .receipt
                .as_ref()
                .and_then(|v| v["output"]["status_code"].as_u64())
                .filter(|s| (400..=999).contains(s))
            else {
                return Ok(false);
            };
            error_code = error;
            message = Some(format!("REST API returned HTTP {status}"));
            ("error", "error", Status::Error)
        }
        ("failed" | "returned" | "completed" | "rest_ready", Some("node_failed")) => {
            error_code = error;
            message = Some("REST activity failed.".to_owned());
            ("error", "error", Status::Error)
        }
        _ => return Ok(false),
    };
    if let Some(code) = error_code {
        native["error"] = json!({"code":code,"message":message,"node_name":row.node_key});
        native["failure"] = json!(true);
        native["cancel_requested"] = json!(true);
    }
    native["status"] = json!(status);
    sqlx::query(
        "UPDATE public.process_node_runs SET status=$2,
        output=CASE WHEN $2='success' THEN $3::jsonb ELSE NULL END,
        finished_at=CASE WHEN $2='unknown' THEN NULL ELSE clock_timestamp() END WHERE id=$1",
    )
    .bind(row.id)
    .bind(node_status)
    .bind(row.receipt)
    .execute(&mut *db)
    .await?;
    sqlx::query(
        "UPDATE public.process_runs SET status=$2,output=$3,error_code=$4,error_message=$5,
        engine_metadata=jsonb_set(engine_metadata,'{native}',$6),updated_at=clock_timestamp(),
        finished_at=CASE WHEN $2='cancelling' THEN NULL ELSE clock_timestamp() END WHERE id=$1",
    )
    .bind(run)
    .bind(status)
    .bind(output)
    .bind(error_code)
    .bind(message)
    .bind(native)
    .execute(&mut *db)
    .await?;
    event(
        db,
        run,
        &format!("engine:snapshot:{status}"),
        "galaris",
        "engine.snapshot",
        json!({"to":status,"accepted":true,"code":error_code}),
    )
    .await?;
    realtime::updated(db, run, notification).await?;
    Ok(true)
}

/// Publish the next intent together with the preceding success. Concurrent
/// workers can only observe the old token or the new one, never both.
async fn enqueue_next(
    db: &mut PgConnection,
    run: Uuid,
    row: &Current,
    task: &Value,
    order: i32,
    mut context: Value,
) -> Result<bool, sqlx::Error> {
    let Some(data) = row.data.as_object() else {
        return Ok(false);
    };
    let Some(target) = task["id"].as_str() else {
        return Ok(false);
    };
    let node = Uuid::new_v4();
    context["integration_baseline"] = row.data.clone();
    context["input_files"] = context["values"]["files"].clone();
    sqlx::query("UPDATE public.process_node_runs SET status='success',output=$2,finished_at=clock_timestamp() WHERE id=$1")
        .bind(row.id).bind(&row.receipt).execute(&mut *db).await?;
    sqlx::query("INSERT INTO public.process_node_runs(id,run_id,node_key,occurrence,admission_order,status,context,started_at)
        VALUES($1,$2,$3,$1::uuid::text,$4,'waiting',$5,clock_timestamp())")
        .bind(node).bind(run).bind(target).bind(order).bind(context).execute(&mut *db).await?;
    let attempt = insert_attempt(db, node, task, data).await?;
    sqlx::query("UPDATE public.process_runs SET engine_metadata=jsonb_set(engine_metadata,
        '{native,frontier_sequence}',to_jsonb($2::integer)),updated_at=clock_timestamp() WHERE id=$1")
        .bind(run).bind(order).execute(&mut *db).await?;
    // Accumulated results may exceed the worker's context budget. Preserve
    // the completed effect and close the new step before any network call.
    if !super::rest_activities::discoverable(db, attempt).await? {
        sqlx::query(
            "UPDATE public.process_node_attempts SET status='failed',
            error='REST continuation exceeds worker limits',finished_at=clock_timestamp()
            WHERE id=$1",
        )
        .bind(attempt)
        .execute(&mut *db)
        .await?;
        return Box::pin(finish(db, run, attempt, Some("node_failed"))).await;
    }
    event(
        db,
        run,
        &format!("rest:next:{}", row.id),
        "native",
        "rest.activity.advanced",
        json!({"from":row.node_key,"to":target}),
    )
    .await?;
    realtime::updated(db, run, Status::Running).await?;
    Ok(true)
}

/// Transfer ownership in the same commit that settles the REST occurrence.
/// The scheduler sees one ready task and the original frozen graph.
async fn handoff(
    db: &mut PgConnection,
    run: Uuid,
    row: &Current,
    task: &Value,
    order: i32,
    context: Value,
) -> Result<bool, sqlx::Error> {
    let Some(target) = task["id"].as_str() else {
        return Ok(false);
    };
    let node = Uuid::new_v4();
    sqlx::query("UPDATE public.process_node_runs SET status='success',output=$2,finished_at=clock_timestamp() WHERE id=$1")
        .bind(row.id).bind(&row.receipt).execute(&mut *db).await?;
    sqlx::query("INSERT INTO public.process_node_runs(id,run_id,node_key,occurrence,admission_order,status,context)
        VALUES($1,$2,$3,$1::uuid::text,$4,'ready',$5)")
        .bind(node).bind(run).bind(target).bind(order).bind(context).execute(&mut *db).await?;
    sqlx::query("UPDATE public.process_runs SET engine_metadata=jsonb_set(engine_metadata,
        '{native}',engine_metadata->'native'||jsonb_build_object('execution_profile',$2::text,
        'frontier_sequence',$3::integer,'sequence',$3::integer)),updated_at=clock_timestamp() WHERE id=$1")
        .bind(run).bind(super::scheduled_admission::PROFILE).bind(order).execute(&mut *db).await?;
    event(
        db,
        run,
        &format!("rest:next:{}", row.id),
        "native",
        "rest.activity.advanced",
        json!({"from":row.node_key,"to":target}),
    )
    .await?;
    realtime::updated(db, run, Status::Running).await?;
    Ok(true)
}

async fn insert_attempt(
    db: &mut PgConnection,
    node: Uuid,
    task: &Value,
    data: &serde_json::Map<String, Value>,
) -> Result<Uuid, sqlx::Error> {
    let intent = super::rest_activities::intent(task, data);
    // A missing dynamic input is a pre-send rejection, never grounds for
    // discarding an already integrated result or repeating the previous call.
    let (status, ports, receipt) = match intent {
        Some((ports, request)) => (
            "rest_ready",
            Value::Object(ports),
            json!({"request":request}),
        ),
        None => ("failed", json!({}), json!({"status":"rejected"})),
    };
    let attempt = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.process_node_attempts(id,node_run_id,number,status,input,receipt)
        VALUES($1,$2,1,$3,$4,$5)",
    )
    .bind(attempt)
    .bind(node)
    .bind(status)
    .bind(ports)
    .bind(receipt)
    .execute(&mut *db)
    .await?;

    super::rest_activities::wake(db).await?;
    Ok(attempt)
}

/// Transfer the ready occurrence under the scheduler's run lock. Dispatch
/// rechecks live permissions and account bindings after this commit.
pub(super) async fn enter_rest(
    db: &mut PgConnection,
    run: Uuid,
    node: Uuid,
    task: &Value,
    data: &Value,
    native: &Value,
) -> Result<bool, sqlx::Error> {
    let Some(values) = data.as_object() else {
        return Ok(false);
    };
    // A rejected transition must leave the occurrence ready for the
    // scheduler's failure handler, with no pending request.
    let mut transfer = sqlx::Connection::begin(db).await?;
    let db = &mut *transfer;
    sqlx::query("UPDATE public.process_node_runs n SET status='waiting',started_at=clock_timestamp(),
        context=n.context||jsonb_build_object('body_path','[]'::jsonb,'forks','[]'::jsonb,
          'integration_baseline',r.data,'input_files','[]'::jsonb,
          'values',jsonb_build_object('data',r.data,'input',r.input,'files','[]'::jsonb,
          'results',coalesce(r.launch_snapshot#>'{retry_checkpoint,results}','{}'::jsonb)||
            coalesce((SELECT jsonb_object_agg(p.node_key,p.output) FROM public.process_node_runs p
              WHERE p.run_id=r.id AND p.status='success' AND p.output IS NOT NULL),'{}'::jsonb)))
        FROM public.process_runs r WHERE n.id=$1 AND n.run_id=r.id AND r.id=$2 AND n.status='ready'")
        .bind(node).bind(run).execute(&mut *db).await?;
    sqlx::query("UPDATE public.process_runs SET engine_metadata=jsonb_set(engine_metadata,'{native}',
        $2::jsonb - 'execution_profile' - 'decision_poll_after'),updated_at=clock_timestamp() WHERE id=$1")
        .bind(run).bind(native).execute(&mut *db).await?;
    let attempt = insert_attempt(db, node, task, values).await?;
    if !super::rest_activities::accepts_start(&mut transfer, attempt).await? {
        transfer.rollback().await?;
        return Ok(false);
    }
    realtime::updated(&mut transfer, run, Status::Running).await?;
    transfer.commit().await?;
    Ok(true)
}
