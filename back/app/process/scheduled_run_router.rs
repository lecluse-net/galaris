//! Browser inspection of persisted native runs, including existing Calendar schedules.

use crate::app::process::persistence::scheduled_run_router as statements;
use axum::{
    Json, Router,
    extract::{Path, Query, State, rejection::{PathRejection, QueryRejection}},
    http::{HeaderMap, StatusCode, header},
    response::IntoResponse,
    routing::get,
};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{FromRow, PgConnection};
use uuid::Uuid;

use super::{
    scheduled_admission::PROFILE,
    scheduled_control::{CAN_CANCEL, CONTROL},
};
use crate::core::{
    authorize,
    http::{ApiError, AppState},
    user::Actor,
};

mod files;
mod operational;
pub(super) mod retry;
#[cfg(all(test, galaris_server))]
#[path = "tests/scheduled_run_router/mod.rs"]
mod tests;
#[cfg(all(test, galaris_server))]
pub(super) use tests::verify;

const READ: &[&str] = &["PROCESS_READ", "PROCESS_EDIT", "PROCESS_ADMIN"];

pub(super) fn profile_routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/processes/internal/decision-models",
            get(decision_models),
        )
        .route("/api/processes/internal/llm-profiles", get(llm_profiles))
}

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/processes/internal/runs/{id}", get(inspect))
}

async fn decision_models(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Vec<Value>>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, READ).await?;
    let mut db = state.pool.acquire().await?;
    Ok(Json(
        super::capabilities::MODELS.emit(&mut *db).await.map_err(super::capabilities::unavailable)??,
    ))
}

async fn llm_profiles(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, READ).await?;
    let mut tx = state.pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .await?;
    let options = super::capabilities::PROFILES.emit(&mut *tx).await.map_err(super::capabilities::unavailable)??;
    tx.commit().await?;
    Ok(Json(options))
}

#[derive(Deserialize)]
struct Filters {
    #[serde(default = "first")]
    page: i64,
    #[serde(default = "page_size")]
    page_size: i64,
    #[serde(default)]
    after_event: i64,
    agent_id: Option<i32>,
}

fn first() -> i64 {
    1
}
fn page_size() -> i64 {
    50
}

fn offset(query: &Filters) -> Result<i64, ApiError> {
    if query.page < 1
        || query.page_size < 1
        || query.after_event < 0
        || query.agent_id.is_some_and(|id| id <= 0)
    {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid Process run pagination",
        ));
    }
    Ok((query.page - 1).saturating_mul(query.page_size))
}


#[derive(FromRow)]
struct RunView {
    status: String,
    view: Option<Value>,
    children: Vec<Uuid>,
    writable: bool,
    can_read_definition: bool,
    global: bool,
    admin: bool,
    local_runtime: bool,
    local_control: bool,
}

async fn context(
    db: &mut PgConnection,
    actor: &Actor,
    headers: &HeaderMap,
    id: Uuid,
    agent: Option<i32>,
) -> Result<(RunView, bool), ApiError> {
    let grants = super::run_access::Grants::require(db, actor, headers, READ).await?;
    let (global, admin) = grants.acting_as(db, actor, agent).await?;

    // Only the run, its parent and its immediate children participate. Each
    // link needs its own ACL or a delegation covering that run's launcher.
    sqlx::query(crate::app::process::persistence::DISABLE_JIT).execute(&mut *db).await?;
    let access = crate::app::process::capabilities::visibility(db, agent).await?;
    let local = "coalesce((r.launch_snapshot->>'calendar_dispatch_runtime'='rust'
                  OR r.launch_snapshot->>'mcp_dispatch_runtime'='rust'
                  OR r.launch_snapshot->>'http_dispatch_runtime'='rust' OR r.launch_snapshot->>'event_dispatch_runtime'='rust')
                  AND r.engine_metadata#>>'{native,execution_profile}'=$6, false)";
    sqlx::query_as(sqlx::AssertSqlSafe(statements::context_select_runs(&local, &CAN_CANCEL)))
    .bind(id)
    .bind(actor.user.id)
    .bind(global)
    .bind(agent)
    .bind(admin)
    .bind(PROFILE).bind(access.launchers)
    .fetch_optional(db)
    .await?
    .map(|run| (run, grants.any(CONTROL)))
    .ok_or_else(not_found)
}

fn not_found() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "Internal run not found")
}

async fn inspect(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    path: Result<Path<Uuid>, PathRejection>,
    filters: Result<Query<Filters>, QueryRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let invalid = || ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid process run query");
    let Path(id) = path.map_err(|_| invalid())?;
    let Query(query) = filters.map_err(|_| invalid())?;
    let offset = offset(&query)?;
    let mut tx = state
        .pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .await?;
    let (run, control) = context(&mut tx, &actor, &headers, id, query.agent_id).await?;
    let mut view = run.view.ok_or_else(|| {
        if run.local_runtime {
            not_found()
        } else {
            ApiError::new(StatusCode::FORBIDDEN, "Run access denied")
        }
    })?;
    // The local worker supports a narrower control profile. Its terminal
    // states and any in-flight cancellation must remain non-interactive.
    let can_control = run.writable && (!run.local_runtime ||
        (run.local_control && control));
    let (total, statuses): (i64, Value) = sqlx::query_as(
        statements::INSPECT_SELECT_NODE_RUNS,
    )
    .bind(id)
    .fetch_one(&mut *tx)
    .await?;
    let nodes: Vec<Value> = sqlx::query_scalar(
        statements::INSPECT_SELECT_NODE_RUNS_2,
    )
    .bind(id)
    .bind(query.page_size)
    .bind(offset)
    .fetch_all(&mut *tx)
    .await?;
    let events: Vec<Value> = sqlx::query_scalar(
        statements::INSPECT_SELECT_RUN_EVENTS,
    )
    .bind(id)
    .bind(query.after_event)
    .bind(query.page_size)
    .fetch_all(&mut *tx)
    .await?;
    view["retry_options"] = if can_control && matches!(run.status.as_str(), "error" | "cancelled") {
        retry::read(&mut tx, id, &view["graph"], run.can_read_definition).await?
    } else {
        Value::Null
    };
    if let Some(actors) = view.get_mut("graph")
        .and_then(|graph| graph.get_mut("actors"))
        .and_then(Value::as_array_mut)
    {
        actors.retain(|role| !matches!(role["id"].as_str(),
            Some("_launching_agent" | "_agent_manager" | "_conversation_participant")));
    }
    view["can_control"] = json!(can_control);
    view["node_statuses"] = statuses;
    view["data_uri"] = json!(format!("galaris://processes/runs/{id}/data"));
    view["attachments_uri"] = json!(format!("galaris://processes/runs/{id}/attachments/"));
    view["files"] = files::read(&mut tx, id, actor.user.id, run.global, query.agent_id, run.admin).await?;
    view["page"] = json!(query.page);
    view["page_size"] = json!(query.page_size);
    view["total"] = json!(total);
    view["event_cursor"] = events.last()
        .map(|event| event["id"].clone()).unwrap_or_else(|| json!(query.after_event));
    view["events"] = Value::Array(events);
    view["nodes"] = Value::Array(nodes);
    view["operational"] =
        operational::read(&mut tx, id, actor.user.id, can_control, &run.children).await?;
    tx.commit().await?;
    Ok(([(header::CACHE_CONTROL, "private, no-store")], Json(view)))
}
