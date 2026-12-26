//! Persist and replay controls for the worker's local BPMN profile.

use axum::{
    Json, Router,
    extract::{Path, State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
    routing::post,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{FromRow, PgConnection, Postgres, Transaction};
use uuid::Uuid;

use crate::core::{
    authorize,
    http::{ApiError, AppState},
    user::Actor,
};

use super::{
    execution_plan::Plan,
    realtime::{self, Status},
    run_access::{NATIVE_WRITE_ACL, PRINCIPALS, SHARE_CONFIG},
    scheduled_admission::PROFILE,
};

pub(super) const CONTROL: &[&str] = &["PROCESS_LAUNCH", "PROCESS_ADMIN"];

// Only an unclaimed start or an already admitted local marking can be
// stopped here. The native worker holds the run lock for each entire step.
pub(super) const CAN_CANCEL: &str = "(r.engine_metadata#>>'{native,lease_until}' IS NULL
      OR (r.engine_metadata#>>'{native,lease_until}')::timestamptz <= now())
     AND (r.status='running' OR (r.status='waiting' AND r.launch_snapshot ? 'native_dossier'
         AND r.engine_metadata#>>'{input_preparation,status}' IN ('collecting','ready')
         AND NOT EXISTS(SELECT FROM public.process_start_jobs j WHERE j.run_id=r.id)
         AND NOT EXISTS(SELECT FROM public.process_node_runs n WHERE n.run_id=r.id))
      OR (r.status='queued' AND EXISTS (
         SELECT FROM public.process_start_jobs j
         WHERE j.run_id=r.id AND j.status='pending' AND j.locked_at IS NULL)))";

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/processes/internal/runs/{id}/control", post(control))
        .route("/api/processes/internal/runs/{id}/cancel", post(cancel))
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Action {
    Pause,
    Resume,
    Step,
    Breakpoints,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Command {
    action: Action,
    #[serde(default)]
    nodes: Vec<String>,
    command_key: Option<Uuid>,
    expected_revision: Option<u64>,
}

#[derive(Serialize, Deserialize)]
struct Receipt {
    run_id: Uuid,
    paused: bool,
    breakpoints: Vec<String>,
    debugger_revision: u64,
}

#[derive(FromRow)]
pub(super) struct Run {
    process_id: i32,
    launcher_agent_id: i32,
    pub(super) status: String,
    pub(super) engine_metadata: Value,
    snapshot: Option<Value>,
}

pub(super) async fn locked_run(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    id: Uuid,
    include_graph: bool,
) -> Result<Run, ApiError> {
    // Both the worker and debugger serialize on the same ProcessRun. Check
    // current grants after any wait for that lock.
    let run = load(tx, id, include_graph).await?;
    let grants = super::run_access::Grants::lock_execution(tx, actor.user.id, actor.role_id).await?;
    if !grants.any(CONTROL) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Missing Process control privilege",
        ));
    }
    let (global, admin) = grants.management();
    // Lock the definition before reading ACL facts, just as the scheduler
    // locks it after the run. The Process sharing editor serializes on it.
    sqlx::query_scalar::<_, i32>(
        "SELECT id FROM public.process_definitions
         WHERE id=$1 AND deleted_at IS NULL AND code IS NOT NULL FOR SHARE",
    )
    .bind(run.process_id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Internal run not found"))?;
    if !writable(tx, run.process_id, actor.user.id, global, admin).await? {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "Run access denied"));
    }
    Ok(run)
}
async fn load(
    tx: &mut Transaction<'_, Postgres>,
    id: Uuid,
    include_graph: bool,
) -> Result<Run, ApiError> {
    let run: Run = sqlx::query_as(
        "SELECT process_id,launcher_agent_id,status,engine_metadata,
                CASE WHEN $3::boolean THEN launch_snapshot #- '{definition,xml}' END AS snapshot
         FROM public.process_runs
         WHERE id=$1 AND deleted_at IS NULL AND engine_code='galaris'
           AND (launch_snapshot->>'calendar_dispatch_runtime'='rust' OR launch_snapshot->>'mcp_dispatch_runtime'='rust'
                OR launch_snapshot->>'http_dispatch_runtime'='rust')
           AND engine_metadata#>>'{native,execution_profile}'=$2
         FOR UPDATE",
    )
    .bind(id)
    .bind(PROFILE)
    .bind(include_graph)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Internal run not found"))?;
    Ok(run)
}

async fn control(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    input: Result<Json<Command>, JsonRejection>,
) -> Result<Json<Receipt>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, CONTROL).await?;
    let Json(command) = input.map_err(|_| invalid("Invalid debugger command"))?;
    let mut tx = state.pool.begin().await?;
    let run = locked_run(
        &mut tx,
        &actor,
        id,
        matches!(command.action, Action::Breakpoints | Action::Step),
    )
    .await?;
    let receipt = execute_control(&mut tx, id, command, run).await?;
    tx.commit().await?;
    Ok(Json(receipt))
}

async fn execute_control(
    tx: &mut PgConnection,
    id: Uuid,
    command: Command,
    run: Run,
) -> Result<Receipt, ApiError> {
    let kind = match command.action {
        Action::Pause => "debugger.pause",
        Action::Resume => "debugger.resume",
        Action::Breakpoints => "debugger.breakpoints",
        Action::Step => "debugger.step",
    };
    let event_id = command.command_key.map(|key| format!("debugger:{key}"));
    if let Some(key) = &event_id
        && let Some((previous_kind, payload)) = sqlx::query_as::<_, (String, Value)>(
            "SELECT event_type,payload FROM public.process_run_events WHERE run_id=$1 AND event_id=$2",
        )
        .bind(id)
        .bind(key)
        .fetch_optional(&mut *tx)
        .await?
    {
        if previous_kind != kind || payload["nodes"] != json!(command.nodes) {
            return Err(invalid("The command key belongs to a different debugger command"));
        }
        let receipt = serde_json::from_value(payload["receipt"].clone())
            .map_err(|_| ApiError::internal())?;

        return Ok(receipt);
    }
    let status = match run.status.as_str() {
        "queued" => Status::Queued,
        "running" => Status::Running,
        "success" | "error" | "cancelled" => {
            return Err(invalid("A terminal run cannot be controlled"));
        }
        _ => return Err(invalid("This Process run cannot be controlled")),
    };
    let mut metadata = run.engine_metadata;
    let native = metadata["native"]
        .as_object_mut()
        .ok_or_else(ApiError::internal)?;
    if native.get("cancel_requested").and_then(Value::as_bool) == Some(true)
        || native.get("python").is_some_and(|job| job["stop"] == "cancelled")
    {
        return Err(invalid("This Process run is stopping"));
    }
    let revision = native
        .get("debugger_revision")
        .map(|value| value.as_u64().ok_or_else(ApiError::internal))
        .transpose()?
        .unwrap_or(0);
    if command
        .expected_revision
        .is_some_and(|expected| expected != revision)
    {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "Debugger state changed; refresh before issuing another command",
        ));
    }
    let next = revision.checked_add(1).ok_or_else(ApiError::internal)?;
    match command.action {
        Action::Pause | Action::Resume | Action::Step => {
            let stepping = matches!(command.action, Action::Step);
            if stepping {
                if native.get("step_root").and_then(Value::as_str).is_some() {
                    return Err(invalid("The current step has not completed"));
                }
                run.snapshot
                    .as_ref()
                    .and_then(|snapshot| Plan::in_run(snapshot, id, run.launcher_agent_id))
                    .filter(Plan::is_interactive)
                    .ok_or_else(|| invalid("The frozen Process execution plan is invalid"))?;
            } else {
                native.remove("step_root");
            }
            let paused = !matches!(command.action, Action::Resume);
            native.insert("paused".into(), json!(paused));
            native.insert("step_pending".into(), json!(stepping));
            if !paused && let Some(hit @ Value::String(_)) = native.get("breakpoint_hit").cloned() {
                native.insert("breakpoint_skip".into(), hit);
            }
        }
        Action::Breakpoints => {
            let plan = run
                .snapshot
                .as_ref()
                .and_then(|snapshot| Plan::in_run(snapshot, id, run.launcher_agent_id))
                .filter(Plan::is_interactive)
                .ok_or_else(|| invalid("The frozen Process execution plan is invalid"))?;
            if command.nodes.iter().any(|key| !plan.contains_node(key)) {
                return Err(invalid("Unknown breakpoint node"));
            }
            let mut seen = std::collections::HashSet::new();
            let configured = command.nodes.iter()
                .filter(|key| seen.insert(key.as_str()))
                .collect::<Vec<_>>();
            native.insert("breakpoints".into(), json!(configured));
        }
    }
    native.insert("debugger_revision".into(), json!(next));
    let breakpoints = native
        .get("breakpoints")
        .cloned()
        .map(serde_json::from_value)
        .transpose()
        .map_err(|_| ApiError::internal())?
        .unwrap_or_default();
    let receipt = Receipt {
        run_id: id,
        paused: native
            .get("paused")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        breakpoints,
        debugger_revision: next,
    };
    let result = sqlx::query(
        "WITH recorded AS (
             INSERT INTO public.process_run_events(run_id,event_id,source,event_type,payload)
             VALUES ($1,$3,'native',$4,$5) ON CONFLICT(run_id,event_id) DO NOTHING
             RETURNING run_id
         )
         UPDATE public.process_runs r SET engine_metadata=$2,updated_at=clock_timestamp()
         FROM recorded WHERE r.id=recorded.run_id",
    )
    .bind(id)
    .bind(metadata)
    .bind(event_id)
    .bind(kind)
    .bind(json!({"nodes": command.nodes, "receipt": receipt}))
    .execute(&mut *tx)
    .await?;
    if result.rows_affected() != 1 {
        return Err(ApiError::new(StatusCode::CONFLICT, "Debugger command already recorded"));
    }
    realtime::updated(tx, id, status).await?;

    Ok(receipt)
}

async fn cancel(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<Value>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, CONTROL).await?;
    let mut tx = state.pool.begin().await?;
    let run = locked_run(&mut tx, &actor, id, true).await?;
    let receipt = execute_cancel(&mut tx, id, run).await?;
    tx.commit().await?;
    Ok(Json(receipt))
}

/// Lab owns the campaign transaction. Only stop a run launched by its owner,
/// then collect the evidence while the Process row is still locked.
pub(crate) async fn cancel_lab_run(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    id: Uuid,
    agent: i32,
) -> Result<Value, ApiError> {
    let run = locked_run(tx, actor, id, true).await.map_err(lab_conflict)?;
    if run.launcher_agent_id != agent {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "Run access denied"));
    }
    let receipt = execute_cancel(tx, id, run).await.map_err(lab_conflict)?;
    Ok(sqlx::query_scalar(
        "SELECT $2::jsonb || jsonb_build_object(
            'definition_revision',launch_snapshot#>'{definition,revision}',
            'duration_seconds',extract(epoch FROM finished_at-started_at))
         FROM public.process_runs WHERE id=$1",
    )
    .bind(id)
    .bind(receipt)
    .fetch_one(&mut **tx)
    .await?)
}

fn lab_conflict(error: ApiError) -> ApiError {
    match error.status() {
        StatusCode::NOT_FOUND | StatusCode::UNPROCESSABLE_ENTITY => ApiError::new(
            StatusCode::CONFLICT,
            "The local worker cannot confirm this stop",
        ),
        _ => error,
    }
}

pub(super) async fn finish_python_cancel(
    tx: &mut Transaction<'_, Postgres>,
    id: Uuid,
) -> Result<(), sqlx::Error> {
    let error = |_| sqlx::Error::Protocol("Unable to confirm Python cancellation".into());
    let run = load(tx, id, true).await.map_err(error)?;
    execute_cancel(tx, id, run).await.map_err(error)?;
    Ok(())
}

async fn execute_cancel(
    transaction: &mut Transaction<'_, Postgres>,
    id: Uuid,
    run: Run,
) -> Result<Value, ApiError> {
    let tx = &mut **transaction;
    let queued = match run.status.as_str() {
        "success" | "error" | "cancelled" => {
            return Ok(json!({"id": id, "status": run.status}));
        }
        "queued" => true,
        "running" | "waiting" => false,
        _ => {
            return Err(invalid(
                "This Process run cannot be stopped by the local worker",
            ));
        }
    };
    run.snapshot
        .as_ref()
        .and_then(|snapshot| Plan::in_run(snapshot, id, run.launcher_agent_id))
        .filter(Plan::is_interactive)
        .ok_or_else(|| invalid("The frozen Process execution plan is invalid"))?;
    let can_cancel: bool = sqlx::query_scalar(&format!(
        "SELECT {CAN_CANCEL} FROM public.process_runs r WHERE r.id=$1"
    ))
    .bind(id)
    .fetch_one(&mut *tx)
    .await?;
    if !can_cancel {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "The local worker cannot confirm this stop",
        ));
    }

    let job = &run.engine_metadata["native"]["python"];
    if job.is_object() && job["stopped"] != true {
        // A DELETE also fences an in-flight PUT. Keep the occurrence live
        // until the original supervisor confirms physical removal.
        if job["stop"] != "cancelled" {
            sqlx::query("UPDATE public.process_runs SET engine_metadata=jsonb_set(engine_metadata,
                '{native}', ((engine_metadata->'native') - 'decision_poll_after') ||
                jsonb_build_object('paused',false,'step_pending',false,'python',
                    (engine_metadata#>'{native,python}') || '{\"stop\":\"cancelled\"}'::jsonb)),
                updated_at=clock_timestamp() WHERE id=$1")
                .bind(id).execute(&mut *tx).await?;
            crate::core::websocket::notify(tx, "process.wake", None, json!({"id":id})).await?;
        }
        return Ok(json!({"id":id,"status":"cancelling"}));
    }

    sqlx::query("UPDATE public.process_node_attempts a SET status='cancelled',finished_at=clock_timestamp()
       FROM public.process_node_runs n WHERE n.run_id=$1 AND n.id=a.node_run_id AND n.status='waiting'
         AND a.status='human_waiting' AND n.context->'native_human'=to_jsonb(a.id)")
       .bind(id).execute(&mut *tx).await?;
    let activity:Option<(Uuid,Uuid,Uuid)>=sqlx::query_as("SELECT n.id,a.id,a.work_id FROM public.process_node_runs n
       JOIN public.process_node_attempts a ON a.node_run_id=n.id WHERE n.run_id=$1 AND n.status='waiting' AND a.status='accepted'
       AND a.work_id::text=n.context->>'native_work' FOR UPDATE OF n,a").bind(id).fetch_optional(&mut *tx).await?;
    let stopping = if let Some((node, attempt, work)) = activity {
        let stop = crate::app::work::scheduled_admission::stop_process(transaction, work, id, node)
            .await
            .map_err(|_| invalid("This Process activity is busy"))?;
        sqlx::query("UPDATE public.process_node_attempts SET status='cancelled',finished_at=clock_timestamp() WHERE id=$1").bind(attempt).execute(&mut **transaction).await?;
        stop
    } else {
        false
    };
    let tx = &mut **transaction;
    // Admission and cancellation share the run lock. An already dispatched
    // provider may still charge the call but cannot advance a successor.
    let pending: Option<(Uuid, Uuid, Uuid)> = sqlx::query_as(
        "SELECT n.id,a.id,(n.context->>'llm_inference_id')::uuid
        FROM public.process_node_runs n JOIN public.process_node_attempts a ON a.node_run_id=n.id
        WHERE n.run_id=$1 AND n.status='ready' AND a.status='llm_waiting' FOR UPDATE OF n,a",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;
    let remote = if let Some((node, attempt, inference)) = pending {
        let running =
            crate::app::llm::store::stop_process_decision(tx, id, node, attempt, inference)
                .await
                .map_err(|_| ApiError::internal())?;
        sqlx::query("UPDATE public.process_node_attempts SET status='cancelled',finished_at=clock_timestamp() WHERE id=$1")
            .bind(attempt).execute(&mut *tx).await?;
        running
    } else {
        stopping
    };
    if queued {
        let job = sqlx::query(
            "UPDATE public.process_start_jobs SET status='cancelled'
             WHERE run_id=$1 AND status='pending' AND locked_at IS NULL",
        )
        .bind(id)
        .execute(&mut *tx)
        .await?;
        if job.rows_affected() != 1 {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "The Process start job is no longer pending",
            ));
        }
    }
    let mut metadata = run.engine_metadata;
    let native = metadata["native"]
        .as_object_mut()
        .ok_or_else(ApiError::internal)?;
    for transient in [
        "python",
        "decision_poll_after",
        "lease",
        "lease_until",
        "wait_refresh_at",
        "breakpoint_hit",
        "breakpoint_skip",
        "step_root",
    ] {
        native.remove(transient);
    }
    native.insert("status".into(), json!("cancelled"));
    native.insert("paused".into(), json!(true));
    native.insert("cancel_requested".into(), json!(true));
    native.insert("step_pending".into(), json!(false));
    if metadata["next_refresh_at"] == "infinity" {
        metadata["next_refresh_at"] = Value::Null;
    }
    metadata["remote_may_continue"] = json!(remote);
    let (from, kind) = match run.status.as_str() {
        "waiting" => ("waiting", "run.inputs.cancelled"),
        "queued" => ("queued", "run.cancelled"),
        _ => ("cancelling", "engine.cancel.confirmed"),
    };
    let requested = (run.status == "running")
        .then(|| json!({"from":"running","to":"cancelling","accepted":true}));
    sqlx::query(
        "WITH cancelled AS (
             UPDATE public.process_runs SET status='cancelled',finished_at=clock_timestamp(),
                 updated_at=clock_timestamp(),engine_metadata=$2 WHERE id=$1
             RETURNING id,finished_at
         ), nodes AS (
             UPDATE public.process_node_runs n SET status='cancelled',finished_at=r.finished_at
             FROM cancelled r WHERE n.run_id=r.id AND (n.status='ready' OR
                 (n.status='waiting' AND n.context ?| ARRAY['native_work','pending_waits','native_human']))
         )
         INSERT INTO public.process_run_events(run_id,event_id,source,event_type,payload)
         SELECT r.id,e.key,'galaris',e.kind,e.payload FROM cancelled r CROSS JOIN (VALUES
             (1,'engine:cancel:requested','engine.cancel.requested',$3::jsonb),
             (2,'engine:cancel:confirmed',$4::text,$5::jsonb)
         ) e(ordinal,key,kind,payload)
         WHERE e.payload IS NOT NULL ORDER BY e.ordinal
         ON CONFLICT(run_id,event_id) DO NOTHING",
    )
    .bind(id)
    .bind(metadata)
    .bind(requested)
    .bind(kind)
    .bind(json!({"from":from,"to":"cancelled","accepted":true,"remote_may_continue":remote}))
    .execute(&mut *tx)
    .await?;
    realtime::updated(tx, id, Status::Cancelled).await?;

    Ok(json!({"id": id, "status": "cancelled"}))
}

async fn writable(
    db: &mut PgConnection,
    definition: i32,
    user: i32,
    global: bool,
    admin: bool,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(&format!(
        "{PRINCIPALS}
         SELECT COALESCE({NATIVE_WRITE_ACL},false)
         FROM public.process_definitions d
         {SHARE_CONFIG}
         WHERE d.id=$1 AND d.code IS NOT NULL AND d.deleted_at IS NULL",
    ))
    .bind(definition)
    .bind(user)
    .bind(global)
    .bind(None::<i32>)
    .bind(admin)
    .fetch_one(db)
    .await
}

fn invalid(message: &'static str) -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, message)
}

fn delegated_command(args: &Value) -> Result<Command, ApiError> {
    let mut fields = args
        .as_object()
        .cloned()
        .ok_or_else(|| invalid("Invalid command"))?;
    fields.remove("run_id");
    if fields.get("nodes").is_some_and(Value::is_null) {
        fields.remove("nodes");
    }
    serde_json::from_value(Value::Object(fields)).map_err(|_| invalid("Invalid debugger command"))
}

pub(super) async fn delegated(
    tx: &mut Transaction<'_, Postgres>,
    id: Uuid,
    command: Option<&Value>,
) -> Result<Value, ApiError> {
    let run = load(tx, id, true).await?;
    if let Some(args) = command {
        let receipt = execute_control(tx, id, delegated_command(args)?, run).await?;
        serde_json::to_value(receipt).map_err(|_| ApiError::internal())
    } else {
        execute_cancel(tx, id, run).await
    }
}
