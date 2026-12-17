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
    app::memory::{CleanupRoots, ContactForgetError},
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
    crate::core::events::Fact::ContactForgotten.commit(tx).await?;

    let removed = result.resources_deleted
        + roots
            .process_committed(
                &state.pool,
                &state.shutdown,
                result.legacy_cleanup_jobs,
                result.managed_cleanup_jobs,
            )
            .await;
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
