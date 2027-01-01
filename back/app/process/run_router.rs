use std::collections::{BTreeMap, BTreeSet};

use super::capabilities::{ProcessCall, CALLS, unavailable};

use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    routing::get,
};
use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::Value;
use sqlx::{FromRow, PgConnection};
use uuid::Uuid;

use super::run_access::visible_run_projection;

pub(super) mod analysis;
pub(super) mod catalogue;
mod list;
mod room;
use crate::core::{
    http::{ApiError, AppState, localized},
    user::Actor,
};
pub use room::room_runs;

const READ: &[&str] = &["PROCESS_READ", "PROCESS_LAUNCH", "PROCESS_ADMIN"];

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/processes/runs", get(list::read))
        .route("/api/processes/runs/{id}", get(detail))
}

#[derive(FromRow, Serialize)]
struct Run {
    id: Uuid,
    process_id: i32,
    workflow_id: String,
    process_label: String,
    launcher_agent_id: i32,
    launcher_agent_code: Option<String>,
    work_id: Option<Uuid>,
    await_work_id: Option<Uuid>,
    service_code: String,
    engine_run_id: Option<String>,
    correlation_id: String,
    status: String,
    input: Value,
    output: Option<Value>,
    engine_metadata: Value,
    error_code: Option<String>,
    error_message: Option<String>,
    started_at: Option<DateTime<Utc>>,
    finished_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
    updated_at: Option<DateTime<Utc>>,
    fresh: bool,
}

#[derive(FromRow, Serialize)]
struct Event {
    id: i32,
    run_id: Uuid,
    event_id: Option<String>,
    source: String,
    event_type: String,
    payload: Value,
    created_at: DateTime<Utc>,
}

#[derive(Serialize)]
struct Detail {
    #[serde(flatten)]
    run: Run,
    summary: &'static str,
    events: Vec<Event>,
    work_ids: BTreeSet<Uuid>,
    llm_calls: Vec<ProcessCall>,
}

async fn detail(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<Detail>, ApiError> {
    let mut db = state
        .pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .await?;
    let (global, admin) = super::run_access::Grants::require(&mut db, &actor, &headers, READ)
        .await?
        .management();
    let mut result = read_detail(&mut db, id, actor.user.id, global, admin)
        .await?
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::NOT_FOUND,
                localized(
                    &headers,
                    ["Run not found.", "Exécution introuvable.", "未找到运行。"],
                ),
            )
        })?;
    result.summary = summary(&result.run.status, &headers);
    db.commit().await?;
    Ok(Json(result))
}

// External runs follow the launcher scope. Native runs inherit the current
// definition ACL and require a live owner unless the viewer is Process admin.
fn scoped_run(selection: &'static str) -> String {
    visible_run_projection(RUN_FIELDS, LAUNCHER, selection)
}
pub(super) const RUN_FIELDS: &str = "r.id, r.process_id,
           COALESCE(d.engine_process_id, r.launch_snapshot->>'workflow_id', '') AS workflow_id,
           COALESCE(d.label, r.launch_snapshot->>'process_label', '') AS process_label,
           r.launcher_agent_id, launcher.code AS launcher_agent_code, r.work_id, r.await_work_id,
           r.engine_code AS service_code, r.engine_run_id, r.correlation_id, r.status,
           r.input, r.output, r.engine_metadata, r.error_code, r.error_message,
           r.started_at, r.finished_at, r.created_at, r.updated_at,
           (r.status IN ('success', 'error', 'cancelled')
            OR COALESCE(r.engine_metadata->>'last_refresh_error', '') = '') AS fresh";
pub(super) const LAUNCHER: &str = "LEFT JOIN public.agents launcher ON launcher.id = r.launcher_agent_id AND launcher.deleted_at IS NULL";

async fn read_detail(
    db: &mut PgConnection,
    id: Uuid,
    viewer: i32,
    global: bool,
    admin: bool,
) -> Result<Option<Detail>, sqlx::Error> {
    let Some(run): Option<Run> = sqlx::query_as(sqlx::AssertSqlSafe(scoped_run("r.id = $1")))
        .bind(id)
        .bind(viewer)
        .bind(global)
        .bind(None::<i32>)
        .bind(admin)
        .fetch_optional(&mut *db)
        .await?
    else {
        return Ok(None);
    };
    with_evidence(db, run).await.map(Some)
}

/// Work links identify candidate runs but never grant access to a definition.
pub async fn work_evidence(
    db: &mut PgConnection,
    actor: &Actor,
    ids: &[Uuid],
) -> Result<Vec<Value>, sqlx::Error> {
    let (global, admin) = super::run_access::Grants::read(&mut *db, actor).await?.management();
    let sql = scoped_run("r.work_id=ANY($1) OR r.await_work_id=ANY($1)");
    let runs = sqlx::query_as::<_, Run>(sqlx::AssertSqlSafe(format!("{sql} ORDER BY r.created_at,r.id")))
        .bind(ids)
        .bind(actor.user.id)
        .bind(global)
        .bind(None::<i32>)
        .bind(admin)
        .fetch_all(&mut *db)
        .await?;
    let mut result = Vec::with_capacity(runs.len());
    for mut detail in evidence(db, runs).await? {
        detail.summary = summary(&detail.run.status, &HeaderMap::new());
        result.push(serde_json::json!(detail));
    }
    Ok(result)
}

async fn with_evidence(db: &mut PgConnection, run: Run) -> Result<Detail, sqlx::Error> {
    evidence(db, vec![run]).await?.pop().ok_or(sqlx::Error::RowNotFound)
}

// All callers supply unique, already authorized runs in display order. Load
// both histories in two statements even for a 100-run Lab dossier. Neither
// the linked Work nor an external run grants access to native input origins.
async fn evidence(db: &mut PgConnection, runs: Vec<Run>) -> Result<Vec<Detail>, sqlx::Error> {
    if runs.is_empty() {
        return Ok(Vec::new());
    }
    let mut details = Vec::with_capacity(runs.len());
    let mut positions = BTreeMap::new();
    let mut external = Vec::new();
    for run in runs {
        positions.insert(run.id, details.len());
        if run.service_code != "galaris" {
            external.push(run.id);
        }
        let work_ids = [run.work_id, run.await_work_id].into_iter().flatten().collect();
        details.push(Detail {
            run,
            summary: "",
            events: Vec::new(),
            work_ids,
            llm_calls: Vec::new(),
        });
    }
    let ids = positions.keys().copied().collect::<Vec<_>>();
    let (events, calls) = histories(db, &ids, &external).await?;
    for event in events {
        details[positions[&event.run_id]].events.push(event);
    }
    for call in calls {
        let detail = &mut details[positions[&call.process_run_id]];
        detail.work_ids.extend(call.work_id);
        detail.llm_calls.push(call);
    }
    Ok(details)
}

async fn histories(
    db: &mut PgConnection,
    ids: &[Uuid],
    external: &[Uuid],
) -> Result<(Vec<Event>, Vec<ProcessCall>), sqlx::Error> {
    let events = sqlx::query_as::<_, Event>(
        "SELECT id,run_id,event_id,source,event_type,payload,created_at
         FROM public.process_run_events
         WHERE run_id=ANY($1) AND (run_id=ANY($2) OR event_type <> 'run.inputs.provenance')
         ORDER BY run_id,created_at,id",
    )
    .bind(ids)
    .bind(external)
    .fetch_all(&mut *db)
    .await?;
    Ok((events, CALLS.emit((db, ids)).await.map_err(unavailable)??))
}

pub(super) fn summary(status: &str, headers: &HeaderMap) -> &'static str {
    let messages = match status {
        "queued" => [
            "The process is queued.",
            "Le processus est en file d’attente.",
            "流程已排队。",
        ],
        "running" => [
            "The process is running.",
            "Le processus est en cours.",
            "流程正在运行。",
        ],
        "waiting" => [
            "The process is waiting for an external or human event.",
            "Le processus attend un événement externe ou humain.",
            "流程正在等待外部事件或人工操作。",
        ],
        "success" => [
            "The process completed successfully.",
            "Le processus s’est terminé avec succès.",
            "流程已成功完成。",
        ],
        "error" => [
            "The process completed with an error.",
            "Le processus s’est terminé en erreur.",
            "流程执行出错。",
        ],
        "cancelling" => [
            "The process is being cancelled.",
            "L’annulation du processus est en cours.",
            "正在取消流程。",
        ],
        "cancelled" => [
            "The process was cancelled.",
            "Le processus a été annulé.",
            "流程已取消。",
        ],
        _ => [
            "The process status could not be determined.",
            "L’état du processus n’a pas pu être déterminé.",
            "无法确定流程状态。",
        ],
    };
    localized(headers, messages)
}

#[cfg(all(test, galaris_server))]
#[path = "tests/run_router/mod.rs"]
pub(super) mod tests;
