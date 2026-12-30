//! Resolve a maintenance finding under its current agent's management scope.
mod apply;

use axum::{
    Json, Router,
    extract::{Path, State, rejection::PathRejection},
    http::{HeaderMap, StatusCode},
    routing::post,
};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use super::{access::Access, findings::{Finding, Target}};
use crate::core::{
    http::{ApiError, AppState},
    user::Actor,
};

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/api/memory/findings/{finding_id}/dismiss", post(dismiss))
}

pub(super) fn apply_routes() -> Router<AppState> {
    Router::new().route(
        "/api/memory/findings/{finding_id}/apply",
        post(apply::handle),
    )
}

fn identifier(path: Result<Path<Uuid>, PathRejection>) -> Result<Uuid, ApiError> {
    path.map(|Path(id)| id).map_err(|_| {
        ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid Memory finding identifier.",
        )
    })
}

async fn scope(
    db: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    headers: &HeaderMap,
    id: Uuid,
) -> Result<Target, ApiError> {
    let privileges = &["MEMORY_EDIT", "MEMORY_ADMIN"];
    let Some(access) = Access::lock(db, actor, privileges, &[]).await? else {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Memory access denied.",
        ));
    };
    let target = Target::load(db, id).await?;
    access.require_agent(db, target.agent, headers).await?;
    Ok(target)
}

async fn dismiss(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    path: Result<Path<Uuid>, PathRejection>,
) -> Result<Json<Finding>, ApiError> {
    let id = identifier(path)?;
    let mut db = state.pool.begin().await?;
    let target = scope(&mut db, &actor, &headers, id).await?;
    let finding = target.dismiss(&mut db, actor.user.id).await?;
    db.commit().await?;
    Ok(Json(finding))
}

#[cfg(test)]
#[path = "tests/finding_router/mod.rs"]
mod tests;
