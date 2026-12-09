use std::collections::BTreeSet;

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

use super::run_access::visible_run_query;
use crate::core::{
    authorize,
    http::{ApiError, AppState, localized},
    user::Actor,
};

const READ: &[&str] = &["PROCESS_READ", "PROCESS_LAUNCH", "PROCESS_ADMIN"];

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/api/processes/runs/{id}", get(detail))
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

#[derive(FromRow, Serialize)]
struct Call {
    id: Uuid,
    work_id: Option<Uuid>,
    purpose: Option<String>,
    provider_name: String,
    requested_model: String,
    effective_model: String,
    status: String,
    duration: f64,
    input_tokens: i32,
    cache_read_tokens: i32,
    output_tokens: i32,
    cost: f64,
    error: Option<String>,
    started_at: DateTime<Utc>,
}

#[derive(Serialize)]
struct Detail {
    #[serde(flatten)]
    run: Run,
    summary: &'static str,
    events: Vec<Event>,
    work_ids: BTreeSet<Uuid>,
    llm_calls: Vec<Call>,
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
    if !authorize::check_any_in(&mut *db, &actor, READ).await? {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            localized(
                &headers,
                [
                    "Missing privilege: ['PROCESS_READ', 'PROCESS_LAUNCH', 'PROCESS_ADMIN']",
                    "Privilège manquant : ['PROCESS_READ', 'PROCESS_LAUNCH', 'PROCESS_ADMIN']",
                    "缺少权限：['PROCESS_READ', 'PROCESS_LAUNCH', 'PROCESS_ADMIN']",
                ],
            ),
        ));
    }
    let global = authorize::check_any_in(&mut *db, &actor, &["AGENT_MANAGE_ALL"]).await?;
    let admin = authorize::check_any_in(&mut *db, &actor, &["PROCESS_ADMIN"]).await?;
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
fn scoped_run() -> String {
    visible_run_query(
        "r.id, r.process_id,
           COALESCE(d.engine_process_id, r.launch_snapshot->>'workflow_id', '') AS workflow_id,
           COALESCE(d.label, r.launch_snapshot->>'process_label', '') AS process_label,
           r.launcher_agent_id, launcher.code AS launcher_agent_code, r.work_id, r.await_work_id,
           r.engine_code AS service_code, r.engine_run_id, r.correlation_id, r.status,
           r.input, r.output, r.engine_metadata, r.error_code, r.error_message,
           r.started_at, r.finished_at, r.created_at, r.updated_at,
           (r.status IN ('success', 'error', 'cancelled')
            OR COALESCE(r.engine_metadata->>'last_refresh_error', '') = '') AS fresh",
        "LEFT JOIN public.agents launcher ON launcher.id = r.launcher_agent_id AND launcher.deleted_at IS NULL",
    )
}

async fn read_detail(
    db: &mut PgConnection,
    id: Uuid,
    viewer: i32,
    global: bool,
    admin: bool,
) -> Result<Option<Detail>, sqlx::Error> {
    let Some(run): Option<Run> = sqlx::query_as(&scoped_run())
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
    let events = sqlx::query_as(
        "SELECT id, run_id, event_id, source, event_type, payload, created_at
         FROM public.process_run_events
         WHERE run_id = $1 AND ($2 OR event_type <> 'run.inputs.provenance')
         ORDER BY created_at, id",
    )
    .bind(id)
    .bind(run.service_code != "galaris")
    .fetch_all(&mut *db)
    .await?;
    let llm_calls: Vec<Call> = sqlx::query_as(
        "SELECT id, work_id, purpose, provider_name, requested_model, effective_model,
                status, duration, input_tokens, cache_read_tokens, output_tokens, cost, error, started_at
         FROM public.llm_calls WHERE process_run_id = $1 AND deleted_at IS NULL ORDER BY started_at, id",
    )
    .bind(id)
    .fetch_all(db)
    .await?;
    let work_ids = [run.work_id, run.await_work_id]
        .into_iter()
        .chain(llm_calls.iter().map(|call| call.work_id))
        .flatten()
        .collect();
    Ok(Some(Detail {
        run,
        summary: "",
        events,
        work_ids,
        llm_calls,
    }))
}

fn summary(status: &str, headers: &HeaderMap) -> &'static str {
    let messages = match status {
        "queued" => ["The process is queued.", "Le processus est en file d’attente.", "流程已排队。"],
        "running" => ["The process is running.", "Le processus est en cours.", "流程正在运行。"],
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

#[cfg(test)]
mod tests;
