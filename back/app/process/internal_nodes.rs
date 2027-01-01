//! Inspect one occurrence under its run's current permissions. A parent's
//! visibility never transfers to the runs referenced by its attempts.
use crate::app::process::persistence::internal_nodes as statements;
use axum::{
    Json, Router,
    extract::{
        Path, Query, State,
        rejection::{PathRejection, QueryRejection},
    },
    http::{HeaderMap, StatusCode, header},
    response::IntoResponse,
    routing::get,
};
use chrono::{DateTime, SecondsFormat, Utc};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::core::{
    http::{ApiError, AppState},
    user::Actor,
};

#[cfg(all(test, galaris_server))]
#[path = "tests/internal_nodes/mod.rs"]
mod tests;
#[cfg(all(test, galaris_server))]
pub(super) use tests::verify;

pub(super) fn routes() -> Router<AppState> {
    Router::new().route(
        "/api/processes/internal/runs/{id}/nodes/{node}",
        get(inspect),
    )
}

#[derive(Deserialize)]
struct Filters {
    agent_id: Option<i32>,
}

async fn inspect(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    path: Result<Path<(Uuid, Uuid)>, PathRejection>,
    filters: Result<Query<Filters>, QueryRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let invalid = || {
        ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid node occurrence query",
        )
    };
    let Path((run, node)) = path.map_err(|_| invalid())?;
    let Query(Filters { agent_id }) = filters.map_err(|_| invalid())?;
    let mut tx = state
        .pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .await?;
    let super::run_access::AuthorizedRun { global, admin, .. } = super::run_access::require_run(
        &mut tx, &actor, &headers, run, agent_id, super::run_access::Access::Read,
    )
    .await?;
    let access = crate::app::process::capabilities::visibility(&mut tx, agent_id).await?;
    let sql = statements::inspect_select_runs();
    let (mut occurrence, started, finished): (Value, Option<DateTime<Utc>>, Option<DateTime<Utc>>) =
        sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(node)
            .bind(actor.user.id)
            .bind(global)
            .bind(agent_id)
            .bind(admin)
            .bind(run).bind(access.launchers)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Node occurrence not found"))?;
    super::decisions::restore_occurrence(&mut tx, run, node, &mut occurrence).await?;
    tx.commit().await?;
    for (field, date) in [("started_at", started), ("finished_at", finished)] {
        occurrence[field] = json!(date.map(|time| {
            let precision = if time.timestamp_subsec_micros() == 0 {
                SecondsFormat::Secs
            } else {
                SecondsFormat::Micros
            };
            time.to_rfc3339_opts(precision, false)
        }));
    }
    Ok((
        [(header::CACHE_CONTROL, "private, no-store")],
        Json(occurrence),
    ))
}
