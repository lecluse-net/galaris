//! Native Contact forgetting on a writable legacy store and FileStore.

use axum::{
    Extension, Json, Router,
    extract::{Path, State},
    http::StatusCode,
    routing::delete,
};
use serde::Serialize;
use uuid::Uuid;

use crate::{
    app::memory::{
        CleanupRoots, ContactForgetError, LegacyCleanup, ManagedCleanup, process_managed_cleanup,
    },
    core::{
        http::{ApiError, AppState},
        user::Actor,
    },
};

use super::{forgetting::forget_in, reference::ReferenceCounts, router::parse_id};

pub(crate) fn routes(roots: CleanupRoots) -> Router<AppState> {
    Router::new()
        .route("/api/contacts/{id}", delete(forget))
        .layer(Extension(roots))
}

#[derive(Serialize)]
struct ContactForgotten {
    forgotten_contact_item_id: Uuid,
    forgotten_memories: usize,
    resources_deleted: i64,
    cleared: ReferenceCounts,
}

fn failure(error: ContactForgetError) -> ApiError {
    match error {
        ContactForgetError::Forbidden => ApiError::new(
            StatusCode::FORBIDDEN,
            "Contact forgetting requires CONTACT_EDIT and MEMORY_EDIT.",
        ),
        ContactForgetError::NotFound => ApiError::new(StatusCode::NOT_FOUND, "Contact not found."),
        ContactForgetError::Conflict => {
            ApiError::new(StatusCode::CONFLICT, "A linked memory cannot be forgotten.")
        }
        ContactForgetError::UnsupportedStorage => ApiError::new(
            StatusCode::CONFLICT,
            "A linked resource requires an unsupported storage cleanup.",
        ),
        ContactForgetError::Database(error) => error.into(),
        ContactForgetError::Rollback { .. } => ApiError::internal(),
    }
}

async fn forget(
    State(state): State<AppState>,
    Extension(roots): Extension<CleanupRoots>,
    actor: Actor,
    Path(raw): Path<String>,
) -> Result<Json<ContactForgotten>, ApiError> {
    let id = parse_id(&raw)?;
    let mut tx = state.pool.begin().await?;
    let mut result = forget_in(&mut tx, &actor, id).await.map_err(failure)?;
    tx.commit().await?;

    let mut removed = result.resources_deleted;
    // The logical retirement and the intents are already durable. Count only
    // files this request actually removed, not archives, retries or absences.
    for job in result.legacy_cleanup_jobs {
        if state.shutdown.is_cancelled() {
            break;
        }
        match roots.process_legacy(&state.pool, Some(job)).await {
            Ok(LegacyCleanup::Removed) => removed += 1,
            Err(_) => tracing::warn!(%job, "Contact legacy cleanup left for replay"),
            _ => {}
        }
    }
    for job in result.managed_cleanup_jobs {
        if state.shutdown.is_cancelled() {
            break;
        }
        match process_managed_cleanup(&state.pool, &roots.managed, Some(job)).await {
            Ok(ManagedCleanup::Removed) => removed += 1,
            Err(_) => tracing::warn!(%job, "Contact managed cleanup left for replay"),
            _ => {}
        }
    }
    if let Some(count) = result.cleared.remove("tasks") {
        result.cleared.insert("work_items", count);
    }
    Ok(Json(ContactForgotten {
        forgotten_contact_item_id: id,
        forgotten_memories: result.forgotten_memories,
        resources_deleted: removed,
        cleared: result.cleared,
    }))
}
