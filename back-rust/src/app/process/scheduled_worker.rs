//! Durable Process execution for the deterministic, local BPMN profile.
//! Each transition commits the marking and its journal together.

use std::time::Duration;

use serde_json::{Value, json};
use sqlx::{FromRow, PgConnection, PgPool};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::{
    execution_plan::{Plan, Transition, branch_receipt},
    realtime::{self, Status},
    scheduled_admission::{PROFILE, event, visible_definition},
};

#[derive(FromRow)]
struct Run {
    id: Uuid,
    process_id: i32,
    launcher_agent_id: i32,
    status: String,
    launch_snapshot: Value,
    engine_metadata: Value,
    input: Value,
    data: Value,
}

#[derive(FromRow)]
struct Node {
    id: Uuid,
    node_key: String,
    admission_order: i64,
    context: Value,
    started: bool,
}

pub(crate) async fn serve(pool: PgPool, shutdown: CancellationToken) {
    loop {
        if shutdown.is_cancelled() {
            break;
        }
        let delay = match step(&pool).await {
            Ok(true) => {
                tokio::task::yield_now().await;
                continue;
            }
            Ok(false) => Duration::from_secs(1),
            Err(error) => {
                tracing::warn!(%error, "Scheduled Process transition could not be committed");
                Duration::from_secs(5)
            }
        };
        tokio::select! {
            _ = shutdown.cancelled() => break,
            _ = tokio::time::sleep(delay) => {},
        }
    }
}

pub(super) async fn step(pool: &PgPool) -> Result<bool, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let run: Option<Run> = sqlx::query_as(
        "SELECT r.id,r.process_id,r.launcher_agent_id,r.status,r.launch_snapshot,r.engine_metadata,r.input,r.data
         FROM public.process_runs r WHERE r.status IN ('queued','running') AND r.deleted_at IS NULL
           AND r.engine_code='galaris' AND r.launch_snapshot->>'calendar_dispatch_runtime'='rust'
           AND r.engine_metadata#>>'{native,execution_profile}'=$1
           AND (r.engine_metadata#>'{native,cancel_requested}') IS DISTINCT FROM 'true'::jsonb
           AND ((r.engine_metadata#>'{native,paused}') IS DISTINCT FROM 'true'::jsonb
               OR (r.engine_metadata#>'{native,step_pending}') IS NOT DISTINCT FROM 'true'::jsonb)
           AND (r.engine_metadata#>>'{native,lease_until}' IS NULL
                OR (r.engine_metadata#>>'{native,lease_until}')::timestamptz <= now())
           AND (r.status='running' OR EXISTS(
               SELECT FROM public.process_start_jobs j WHERE j.run_id=r.id AND j.status='pending' AND j.available_at<=now()))
         ORDER BY r.updated_at NULLS FIRST,r.created_at,r.id LIMIT 1 FOR UPDATE OF r SKIP LOCKED",
    ).bind(PROFILE).fetch_optional(&mut *tx).await?;
    if let Some(run) = run {
        advance(&mut tx, run).await?;
        tx.commit().await?;
        Ok(true)
    } else {
        Ok(false)
    }
}

async fn advance(db: &mut PgConnection, mut run: Run) -> Result<(), sqlx::Error> {
    let Some(plan) = run
        .launch_snapshot
        .pointer("/definition/graph")
        .and_then(Plan::from_frozen)
        .filter(Plan::is_local)
    else {
        return fail(db, run.id, "invalid_launch_snapshot").await;
    };
    if run.status == "queued" {
        return initialize(db, &run, &plan).await;
    }
    let frontier: Vec<Node> = sqlx::query_as(
        "SELECT id,node_key,admission_order,context,started_at IS NOT NULL AS started
         FROM public.process_node_runs
         WHERE run_id=$1 AND status='ready' ORDER BY admission_order,id LIMIT 2 FOR UPDATE",
    )
    .bind(run.id)
    .fetch_all(&mut *db)
    .await?;
    let [node] = frontier.as_slice() else {
        return fail(db, run.id, "invalid_native_frontier").await;
    };
    let mut context = node.context.clone();
    if !context.is_object() {
        return fail(db, run.id, "invalid_native_frontier").await;
    }
    let mut receipt = json!({"node":node.node_key,"occurrence":node.id});
    let native = &mut run.engine_metadata["native"];
    let occurrence = node.id.to_string();
    let stepping = native["step_pending"].as_bool() == Some(true);
    if native["breakpoint_skip"].as_str() == Some(occurrence.as_str()) {
        if let Some(native) = native.as_object_mut() {
            native.remove("breakpoint_skip");
            native.remove("breakpoint_hit");
        }
    } else if !stepping
        && !node.started
        && native["breakpoints"].as_array().is_some_and(|keys| {
            keys.iter().any(|key| key.as_str() == Some(node.node_key.as_str()))
        })
    {
        // Keep the occurrence ready. The pause and its exact identity are
        // committed before any node output or successor can be written.
        native["paused"] = json!(true);
        native["breakpoint_hit"] = json!(node.id);
        sqlx::query("UPDATE public.process_runs SET engine_metadata=$2,updated_at=clock_timestamp() WHERE id=$1")
            .bind(run.id).bind(run.engine_metadata).execute(&mut *db).await?;
        return realtime::updated(db, run.id, Status::Running).await;
    }
    if stepping {
        // This profile has no child execution or effect outside the run
        // transaction. Consume the command with the occurrence's completion
        // and leave any next occurrence ready, but do not admit it.
        native["step_pending"] = json!(false);
        native["paused"] = json!(true);
        if native["breakpoint_hit"].as_str() == Some(occurrence.as_str())
            && let Some(native) = native.as_object_mut()
        {
            native.remove("breakpoint_hit");
        }
    }
    let output = match plan.transition(&node.node_key, &run.data) {
        Some(Transition::Follow {
            target,
            flow,
            decision,
        }) => {
            enqueue(
                db,
                run.id,
                target,
                node.admission_order + 1,
                Some((node.id, flow)),
            )
            .await?;
            native["frontier_sequence"] = json!(node.admission_order + 1);
            if let Some(decision) = decision {
                let branch = branch_receipt(flow, decision);
                context["branch_receipt"] = branch.clone();
                receipt["branch"] = branch;
            }
            None
        }
        Some(Transition::Finish { values, names }) => {
            let output = Value::Object(values);
            native["status"] = json!("success");
            native["output"] = output.clone();
            native["end_output_names"] = json!(names);
            native["end_results"] = json!({(node.id.to_string()): output});
            Some(output)
        }
        _ => return fail(db, run.id, "invalid_native_transition").await,
    };
    let status = if output.is_some() { Status::Success } else { Status::Running };
    let sequence = native["sequence"].as_i64().unwrap_or_default();
    native["sequence"] = json!(sequence + 1);
    if let Some(native) = native.as_object_mut() {
        native.remove("lease");
        native.remove("lease_until");
    }
    sqlx::query(
        "UPDATE public.process_node_runs SET status='success',started_at=COALESCE(started_at,clock_timestamp()),
             finished_at=clock_timestamp(),output=$2,context=$3 WHERE id=$1",
    ).bind(node.id).bind(&output).bind(context).execute(&mut *db).await?;
    event(
        db,
        run.id,
        &format!("node:{}:success", node.id),
        "native",
        "node.completed",
        receipt,
    )
    .await?;
    if let Some(output) = output {
        sqlx::query(
            "UPDATE public.process_runs SET status='success',output=$2,finished_at=clock_timestamp(),
             updated_at=clock_timestamp(),engine_metadata=$3 WHERE id=$1",
        ).bind(run.id).bind(output).bind(run.engine_metadata).execute(&mut *db).await?;
        event(
            db,
            run.id,
            "engine:snapshot:success",
            "galaris",
            "engine.snapshot",
            json!({"from":"running","to":"success","accepted":true}),
        )
        .await?;
    } else {
        sqlx::query("UPDATE public.process_runs SET engine_metadata=$2,updated_at=clock_timestamp() WHERE id=$1")
            .bind(run.id).bind(run.engine_metadata).execute(&mut *db).await?;
    }
    realtime::updated(db, run.id, status).await
}

async fn initialize(db: &mut PgConnection, run: &Run, plan: &Plan) -> Result<(), sqlx::Error> {
    let allowed = visible_definition(
        db,
        run.launcher_agent_id,
        run.process_id,
        run.launch_snapshot["scheduled_by_agent"]
            .as_bool()
            .unwrap_or(false),
    )
    .await?;
    if !allowed.is_some_and(|definition| {
        Some(definition.workflow.as_str()) == run.launch_snapshot["workflow_id"].as_str()
            && definition.engine == "galaris"
    }) {
        return fail(db, run.id, "calendar_process_unavailable").await;
    }
    let Some(input) = run.input.as_object() else {
        return fail(db, run.id, "invalid_launch_snapshot").await;
    };
    enqueue(db, run.id, &plan.start, 1, None).await?;
    for (name, value) in input {
        sqlx::query(
            "INSERT INTO public.process_variable_changes (run_id,name,origin,value)
             VALUES ($1,$2,'initial',$3)",
        )
        .bind(run.id)
        .bind(name)
        .bind(value)
        .execute(&mut *db)
        .await?;
    }
    sqlx::query("UPDATE public.process_start_jobs SET status='done',locked_at=NULL WHERE run_id=$1 AND status='pending'")
        .bind(run.id).execute(&mut *db).await?;
    let mut initialized = json!({"execution_profile":PROFILE,"status":"running","initialized":true,
        "paused":false,"breakpoints":[],"sequence":1,"frontier_sequence":1});
    // Keep debugger configuration acknowledged while the run was queued.
    for key in ["debugger_revision", "breakpoints", "paused", "step_pending"] {
        if let Some(value) = run.engine_metadata["native"].get(key) {
            initialized[key] = value.clone();
        }
    }
    sqlx::query(
        "UPDATE public.process_runs SET status='running',engine_run_id=id::text,started_at=clock_timestamp(),
         updated_at=clock_timestamp(),data=input,
         execution_state=execution_state||'{\"data_initialized\":true,\"data_writers\":{}}',
         engine_metadata=jsonb_set(engine_metadata,'{native}',$2) WHERE id=$1",
    ).bind(run.id).bind(initialized).execute(&mut *db).await?;
    event(
        db,
        run.id,
        "engine:start:accepted",
        "galaris",
        "engine.start.accepted",
        json!({"from":"queued","to":"running","accepted":true,"engine_run_id":run.id}),
    )
    .await?;
    realtime::updated(db, run.id, Status::Running).await
}

async fn enqueue(
    db: &mut PgConnection,
    run: Uuid,
    node: &str,
    order: i64,
    previous: Option<(Uuid, &str)>,
) -> Result<(), sqlx::Error> {
    let context = match previous {
        Some((node, flow)) => {
            json!({"body_path":[],"token_predecessors":[node],"incoming_flow":flow})
        }
        None => json!({"body_path":[],"token_predecessors":[]}),
    };
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.process_node_runs (id,run_id,node_key,occurrence,admission_order,context)
         VALUES ($1,$2,$3,$4,$5,$6)",
    ).bind(id).bind(run).bind(node).bind(id.to_string()).bind(order).bind(context).execute(db).await?;
    Ok(())
}

async fn fail(db: &mut PgConnection, run: Uuid, code: &str) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE public.process_runs SET status='error',output=NULL,finished_at=clock_timestamp(),
         updated_at=clock_timestamp(),error_code=$2,
         error_message=CASE WHEN $2='calendar_process_unavailable' THEN 'The scheduled process is no longer available to its agent'
                            ELSE 'The durable BPMN marking is invalid' END,
         engine_metadata=jsonb_set(engine_metadata,'{native}',
             ((engine_metadata->'native')-'lease'-'lease_until'-'step_pending')||'{\"status\":\"error\"}')
         WHERE id=$1",
    ).bind(run).bind(code).execute(&mut *db).await?;
    sqlx::query("UPDATE public.process_start_jobs SET status='failed',locked_at=NULL WHERE run_id=$1 AND status='pending'")
        .bind(run).execute(&mut *db).await?;
    sqlx::query("UPDATE public.process_node_runs SET status='error',finished_at=clock_timestamp() WHERE run_id=$1 AND status='ready'")
        .bind(run).execute(&mut *db).await?;
    event(
        db,
        run,
        "engine:snapshot:error",
        "galaris",
        "engine.snapshot",
        json!({"to":"error","accepted":true,"code":code}),
    )
    .await?;
    realtime::updated(db, run, Status::Error).await
}
