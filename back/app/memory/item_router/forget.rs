//! HTTP authorization for the shared private Memory erasure transaction.

use super::*;
use crate::app::memory::{ContactForgetError, browse, forgetting::forget_personal_in, realtime};

#[derive(sqlx::FromRow, PartialEq)]
struct Target {
    owner: Option<i32>,
    protected: bool,
    live_source: bool,
    version: i32,
}

async fn target(tx: &mut Snapshot, item: Uuid, lock: bool) -> Result<Target, ApiError> {
    let clause = if lock { "FOR UPDATE OF m" } else { "" };
    sqlx::query_as(&format!(
        "SELECT m.owner_agent_id AS owner, m.lock_version AS version,
                m.node_kind <> 'memory' OR m.deletion_protected OR m.source_managed
                  OR EXISTS (SELECT FROM public.documents d WHERE d.id=m.id AND d.deleted_at IS NULL)
                  AS protected,
                m.metadata->>'evidence_validator' IS NOT NULL AS live_source
         FROM public.memory_items m WHERE m.id=$1 AND m.deleted_at IS NULL {clause}"
    ))
    .bind(item)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(absent)
}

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
    let before = target(&mut tx, item, false).await?;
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
    // A source check can reopen the transaction. Follow forget_personal's
    // lock order and never transfer a proof to a different revision.
    sqlx::query("SELECT pg_advisory_xact_lock(38172,$1)")
        .bind(owner)
        .execute(&mut *tx)
        .await?;
    if before != target(&mut tx, item, true).await? {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "Memory changed. Refresh and retry.",
        ));
    }
    #[cfg(target_os = "linux")]
    let cleanup = roots.is_some();
    #[cfg(not(target_os = "linux"))]
    let cleanup = false;
    let result = forget_personal_in(&mut tx, owner, item, cleanup)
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
        })?;
    sqlx::query(
        "UPDATE public.memory_items SET deleted_by=$2,updated_by=$2,
                    updated_at=statement_timestamp(), lock_version=lock_version+1 WHERE id=$1",
    )
    .bind(item)
    .bind(actor.user.id)
    .execute(&mut *tx)
    .await?;
    realtime::personal_deleted(&mut tx, item).await?;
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
