//! Persist and replay controls for the worker's local BPMN profile.

use crate::app::process::persistence::scheduled_control as statements;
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
    realtime::{self, Status},
    scheduled_admission::PROFILE,
};

pub(super) const CONTROL: &[&str] = &["PROCESS_LAUNCH", "PROCESS_ADMIN"];

// All native transitions serialize on the run row. A lease is not a
// substitute for the run state, nor proof that a remote effect has stopped.
pub(super) const CAN_CANCEL: &str = "r.status IN ('waiting','queued','running')";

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
        statements::LOCKED_RUN_SELECT_DEFINITIONS,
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
        statements::LOAD_SELECT_RUNS,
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
        matches!(command.action, Action::Breakpoints),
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
            statements::EXECUTE_CONTROL_SELECT_RUN_EVENTS,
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
        "waiting" => Status::Waiting,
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
            let graph = run
                .snapshot
                .as_ref()
                .and_then(|snapshot| snapshot.pointer("/definition/graph"))
                .ok_or_else(|| invalid("Missing Process graph"))?;
            let mut scopes = vec![graph];
            let mut nodes = std::collections::HashSet::new();
            while let Some(scope) = scopes.pop() {
                for node in scope["nodes"].as_array().into_iter().flatten() {
                    if let Some(key) = node["id"].as_str() {
                        nodes.insert(key);
                    }
                    if let Some(body) = node.get("body") {
                        scopes.push(body);
                    }
                }
            }
            if command
                .nodes
                .iter()
                .any(|key| !nodes.contains(key.as_str()))
            {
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
        statements::EXECUTE_CONTROL_INSERT_RUN_EVENTS,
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
    let run = locked_run(&mut tx, &actor, id, false).await?;
    let receipt = execute_cancel(&mut tx, id, run).await?;
    tx.commit().await?;
    Ok(Json(receipt))
}

/// Lab owns the campaign transaction. Only stop a run launched by its owner,
/// then collect the evidence while the Process row is still locked.
pub async fn cancel_lab_run(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    id: Uuid,
    agent: i32,
) -> Result<Value, ApiError> {
    let run = locked_run(tx, actor, id, false)
        .await
        .map_err(lab_conflict)?;
    if run.launcher_agent_id != agent {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "Run access denied"));
    }
    let receipt = execute_cancel(tx, id, run).await.map_err(lab_conflict)?;
    Ok(sqlx::query_scalar(
        statements::CANCEL_LAB_RUN_SELECT_FINISHED_AT,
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
    let run = load(tx, id, false).await.map_err(error)?;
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
    let job = &run.engine_metadata["native"]["python"];
    let unresolved = job["uncertain"] == true;
    if job.is_object() && job["stopped"] != true {
        // A DELETE also fences an in-flight PUT. Keep the occurrence live
        // until the original supervisor confirms physical removal.
        if job["stop"] != "cancelled" {
            sqlx::query(statements::EXECUTE_CANCEL_UPDATE_RUNS)
                .bind(id).execute(&mut *tx).await?;
            crate::core::websocket::notify(tx, "process.wake", None, json!({"id":id})).await?;
        }
        return Ok(json!({"id":id,"status":"cancelling"}));
    }

    sqlx::query(statements::EXECUTE_CANCEL_UPDATE_NODE_ATTEMPTS)
       .bind(id).execute(&mut *tx).await?;
    let activity:Option<(Uuid,Uuid,Uuid)>=sqlx::query_as(statements::EXECUTE_CANCEL_SELECT_NODE_RUNS).bind(id).fetch_optional(&mut *tx).await?;
    let stopping = if let Some((node, attempt, work)) = activity {
        let stop = super::capabilities::work::stop(transaction, work, id, node)
            .await
            .map_err(|_| invalid("This Process activity is busy"))?;
        sqlx::query(statements::EXECUTE_CANCEL_UPDATE_NODE_ATTEMPTS_2).bind(attempt).execute(&mut **transaction).await?;
        stop
    } else {
        false
    };
    let tx = &mut **transaction;
    // Admission and cancellation share the run lock. An already dispatched
    // provider may still charge the call but cannot advance a successor.
    let pending: Option<(Uuid, Uuid, Uuid)> = sqlx::query_as(
        statements::EXECUTE_CANCEL_SELECT_NODE_RUNS_2,
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;
    let mut remote = if let Some((node, attempt, inference)) = pending {
        let running =
            super::capabilities::STOP_INFERENCE.emit((&mut *tx, id, node, attempt, inference))
                .await.map_err(|_| ApiError::internal())??;
        sqlx::query(statements::EXECUTE_CANCEL_UPDATE_NODE_ATTEMPTS_2)
            .bind(attempt).execute(&mut *tx).await?;
        running
    } else {
        stopping
    };
    let in_flight: bool = sqlx::query_scalar(
        statements::EXECUTE_CANCEL_SELECT_NODE_RUNS_3,
    )
    .bind(id)
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query(statements::EXECUTE_CANCEL_UPDATE_NODE_ATTEMPTS_3)
        .bind(id).execute(&mut *tx).await?;
    remote |= unresolved || in_flight
        || stopping
        || run.engine_metadata["native"]["lease_until"]
            .as_str()
            .and_then(|text| chrono::DateTime::parse_from_rfc3339(text).ok())
            .is_some_and(|until| until > chrono::Utc::now());
    if queued || run.status == "waiting" {
        sqlx::query(
            statements::EXECUTE_CANCEL_UPDATE_START_JOBS,
        )
        .bind(id)
        .execute(&mut *tx)
        .await?;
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
        statements::EXECUTE_CANCEL_UPDATE_RUNS_2,
    )
    .bind(id)
    .bind(metadata)
    .bind(requested)
    .bind(kind)
    .bind(json!({"from":from,"to":"cancelled","accepted":true,"remote_may_continue":remote}))
    .bind(unresolved)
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
    sqlx::query_scalar(sqlx::AssertSqlSafe(statements::writable_select_definitions()))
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
    let run = load(tx, id, command.is_some()).await?;
    if let Some(args) = command {
        let receipt = execute_control(tx, id, delegated_command(args)?, run).await?;
        serde_json::to_value(receipt).map_err(|_| ApiError::internal())
    } else {
        execute_cancel(tx, id, run).await
    }
}
