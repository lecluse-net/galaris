//! HTTP authorization for the shared private Memory erasure transaction.

use super::*;
use crate::app::memory::{ContactForgetError, browse, forgetting::PersonalTarget};

pub(super) async fn handle(
    State(state): State<AppState>,
    #[cfg(target_os = "linux")] roots: Option<axum::Extension<crate::app::memory::CleanupRoots>>,
    snapshots: Option<axum::Extension<crate::app::documentation::Snapshots>>,
    actor: Actor,
    headers: HeaderMap,
    path: Result<Path<Uuid>, axum::extract::rejection::PathRejection>,
    query: Result<Query<ActorQuery>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let Path(item) = path.map_err(|_| invalid("Invalid Memory identifier."))?;
    let Query(query) = query.map_err(|_| invalid("Invalid Memory actor."))?;
    let agent = query.actor_agent_id;
    let mut tx = state.pool.begin().await?;
    authorize_agent(&mut tx, &actor, agent, EDIT, false).await?;
    let before = PersonalTarget::inspect(&mut tx, item).await?.ok_or_else(absent)?;
    let owner = before.owner.ok_or_else(forbidden)?;
    if before.protected || agent.is_some_and(|id| id != owner) {
        return Err(forbidden());
    }
    // A read-only memory remains forgettable by its owner. Only a global
    // administrator acting without an agent may bypass live source access.
    if agent.is_some() && before.live_source {
        tx = browse::authorize_item(
            &state,
            &actor,
            &headers,
            snapshots.as_deref(),
            tx,
            owner,
            item,
        )
        .await?;
        authorize_agent(&mut tx, &actor, agent, EDIT, false).await?;
    }
    #[cfg(target_os = "linux")]
    let cleanup = roots.is_some();
    #[cfg(not(target_os = "linux"))]
    let cleanup = false;
    let result = before.forget(&mut tx, actor.user.id, cleanup)
        .await
        .map_err(|err| match err {
            ContactForgetError::Forbidden => forbidden(),
            ContactForgetError::NotFound => absent(),
            ContactForgetError::Conflict | ContactForgetError::UnsupportedStorage => ApiError::new(
                StatusCode::CONFLICT,
                "Memory storage or ownership could not be verified.",
            ),
            ContactForgetError::Database(err) => err.into(),
            ContactForgetError::Rollback { .. } => ApiError::internal(),
        })?
        .ok_or_else(|| ApiError::new(StatusCode::CONFLICT, "Memory changed. Refresh and retry."))?;
    crate::core::events::Fact::MemoryItemForgotten.commit(tx).await?;
    let count = result.resources_deleted;
    #[cfg(target_os = "linux")]
    let count = match roots {
        Some(roots) => {
            count
                + roots
                    .process_committed(
                        &state.pool,
                        &state.shutdown,
                        result.legacy_jobs,
                        result.managed_jobs,
                    )
                    .await
        }
        None => count,
    };
    Ok(Json(json!({"memory_id":item,"resources_deleted":count})))
}
