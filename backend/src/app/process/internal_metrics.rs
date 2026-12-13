//! Accounting for the native run panel, including historical Python runs.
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
use serde::Deserialize;
use serde_json::Value;
use uuid::Uuid;

use super::run_access::{NATIVE_ACL, PRINCIPALS, SHARE_CONFIG};
use crate::core::{
    authorize,
    http::{ApiError, AppState},
    user::Actor,
};

#[cfg(test)]
mod tests;
#[cfg(test)]
pub(super) use tests::verify;

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/api/processes/internal/runs/{id}/metrics", get(metrics))
}

#[derive(Deserialize)]
struct Filters {
    agent_id: Option<i32>,
}

async fn metrics(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    path: Result<Path<Uuid>, PathRejection>,
    filters: Result<Query<Filters>, QueryRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let invalid = || {
        ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid run metrics query",
        )
    };
    let Path(id) = path.map_err(|_| invalid())?;
    let Query(Filters { agent_id }) = filters.map_err(|_| invalid())?;
    let mut tx = state
        .pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .await?;
    super::variable_history::read_graph(&mut tx, &actor, &headers, id, agent_id).await?;
    let global = authorize::check_any_in(&mut *tx, &actor, &["AGENT_MANAGE_ALL"]).await?;
    let admin =
        agent_id.is_none() && authorize::check_any_in(&mut *tx, &actor, &["PROCESS_ADMIN"]).await?;
    let result: Value = sqlx::query_scalar(&accounting_query())
        .bind(id)
        .bind(actor.user.id)
        .bind(global)
        .bind(agent_id)
        .bind(admin)
        .fetch_one(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(([(header::CACHE_CONTROL, "private, no-store")], Json(result)))
}

pub(super) fn accounting_query() -> String {
    include_str!("internal_metrics/accounting.sql")
        .replace("/* principals */", PRINCIPALS)
        .replace("/* sharing */", SHARE_CONFIG)
        .replace("/* native acl */", NATIVE_ACL)
        .replace(
            "/* delegation */",
            &crate::app::services::process_administration_sql().replace("$1", "$4"),
        )
}
