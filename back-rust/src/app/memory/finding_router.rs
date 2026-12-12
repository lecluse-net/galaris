//! Resolve a maintenance finding without changing either memory revision.

use axum::{
    Json, Router,
    extract::{Path, State, rejection::PathRejection},
    http::{HeaderMap, StatusCode},
    routing::post,
};
use uuid::Uuid;

use super::{library_state::Finding, router::require_agent_scope};
use crate::core::{
    authorize,
    http::{ApiError, AppState},
    user::Actor,
};

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/api/memory/findings/{finding_id}/dismiss", post(dismiss))
}

fn absent() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "Memory finding not found.")
}

async fn dismiss(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    path: Result<Path<Uuid>, PathRejection>,
) -> Result<Json<Finding>, ApiError> {
    let Path(id) = path.map_err(|_| {
        ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid Memory finding identifier.",
        )
    })?;
    let mut db = state.pool.begin().await?;
    let privileges = &["MEMORY_EDIT", "MEMORY_ADMIN"];
    if !authorize::lock_any(&mut db, actor.user.id, actor.role_id, privileges).await? {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Memory access denied.",
        ));
    }
    let (agent, primary, related) = sqlx::query_as::<_, (i32, Uuid, Option<Uuid>)>(
        "SELECT m.owner_agent_id, f.primary_item_id, f.related_item_id
         FROM public.memory_findings f
         JOIN public.memory_items m ON m.id=f.primary_item_id
         WHERE f.id=$1 AND m.owner_agent_id IS NOT NULL AND m.deleted_at IS NULL",
    )
    .bind(id)
    .fetch_optional(&mut *db)
    .await?
    .ok_or_else(absent)?;
    require_agent_scope(&mut db, &actor, agent, &headers).await?;

    // Match the list reconciliation lock order. Recheck both owners before
    // returning a finding that can include details about a second memory.
    let items = sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM public.memory_items WHERE id IN ($1,$2)
           AND owner_agent_id=$3 AND (id<>$1 OR deleted_at IS NULL)
         ORDER BY id FOR SHARE",
    )
    .bind(primary)
    .bind(related)
    .bind(agent)
    .fetch_all(&mut *db)
    .await?;
    if !items.contains(&primary) || related.is_some_and(|item| !items.contains(&item)) {
        return Err(absent());
    }

    // Concurrent resolutions serialize on the pending row. A retry cannot
    // replace the first resolver or timestamp, even after an apply.
    let finding = sqlx::query_as::<_, Finding>(
        "UPDATE public.memory_findings
         SET status='dismissed', resolved_at=clock_timestamp(), resolved_by=$2
         WHERE id=$1 AND status='pending' AND primary_item_id=$3
           AND related_item_id IS NOT DISTINCT FROM $4
         RETURNING *",
    )
    .bind(id)
    .bind(actor.user.id)
    .bind(primary)
    .bind(related)
    .fetch_optional(&mut *db)
    .await?
    .ok_or_else(|| ApiError::new(StatusCode::CONFLICT, "This finding is no longer pending."))?;
    db.commit().await?;
    Ok(Json(finding))
}

#[cfg(test)]
mod tests;
