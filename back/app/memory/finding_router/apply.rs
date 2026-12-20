//! Apply a pending maintenance decision against both recorded revisions.
use super::*;
use axum::extract::rejection::JsonRejection;
use serde::Deserialize;

#[derive(Deserialize)]
pub(super) struct Action {
    canonical_item_id: Option<Uuid>,
}

pub(super) async fn handle(
    State(state): State<AppState>,
    #[cfg(target_os = "linux")] roots: Option<axum::Extension<crate::app::memory::CleanupRoots>>,
    actor: Actor,
    headers: HeaderMap,
    path: Result<Path<Uuid>, PathRejection>,
    body: Result<Json<Action>, JsonRejection>,
) -> Result<Json<Finding>, ApiError> {
    let id = identifier(path)?;
    let mut db = state.pool.begin().await?;
    let target = scope(&mut db, &actor, &headers, id).await?;
    let Json(action) = body.map_err(|_| {
        ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid Memory finding action.",
        )
    })?;

    #[cfg(target_os = "linux")]
    let cleanup = roots.is_some();
    #[cfg(not(target_os = "linux"))]
    let cleanup = false;
    let (result, jobs) = target
        .apply(&mut db, actor.user.id, action.canonical_item_id, cleanup)
        .await?;
    db.commit().await?;
    #[cfg(target_os = "linux")]
    if let (Some(roots), Some(jobs)) = (roots, jobs) {
        roots
            .process_committed(
                &state.pool,
                &state.shutdown,
                jobs.legacy_jobs,
                jobs.managed_jobs,
            )
            .await;
    }
    #[cfg(not(target_os = "linux"))]
    let _ = jobs;
    Ok(Json(result))
}
