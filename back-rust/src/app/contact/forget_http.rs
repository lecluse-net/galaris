//! HTTP assembly for qualifying the supported native storage paths. Not
//! merged into the public Contact routes while managed attachments differ.

use std::{path::PathBuf, sync::Arc};

use axum::{
    Extension, Json, Router,
    extract::{Path, State},
    http::StatusCode,
    routing::delete,
};
use serde::Serialize;
use uuid::Uuid;

use crate::{
    app::memory::{ContactForgetError, LegacyCleanup, process_legacy_cleanup},
    core::{
        http::{ApiError, AppState},
        user::Actor,
    },
};

use super::{forgetting::forget_in, reference::ReferenceCounts, router::parse_id};

#[derive(Clone)]
struct LegacyStore(Arc<PathBuf>);

pub(super) fn routes(legacy_root: PathBuf) -> Router<AppState> {
    Router::new()
        .route("/api/contacts/{id}", delete(forget))
        .layer(Extension(LegacyStore(Arc::new(legacy_root))))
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
    Extension(legacy): Extension<LegacyStore>,
    actor: Actor,
    Path(raw): Path<String>,
) -> Result<Json<ContactForgotten>, ApiError> {
    let id = parse_id(&raw)?;
    let mut tx = state.pool.begin().await?;
    let result = forget_in(&mut tx, &actor, id).await.map_err(failure)?;
    tx.commit().await?;

    let mut removed = result.resources_deleted;
    // The logical retirement and the intents are already durable. Count only
    // files this request actually removed, not archives, retries or absences.
    for job in result.legacy_cleanup_jobs {
        match process_legacy_cleanup(&state.pool, &legacy.0, Some(job)).await? {
            LegacyCleanup::Removed => removed += 1,
            LegacyCleanup::Invalid => return Err(ApiError::internal()),
            LegacyCleanup::Idle
            | LegacyCleanup::Absent
            | LegacyCleanup::Retained
            | LegacyCleanup::Deferred => {}
        }
    }
    Ok(Json(ContactForgotten {
        forgotten_contact_item_id: id,
        forgotten_memories: result.forgotten_memories,
        resources_deleted: removed,
        cleared: result.cleared,
    }))
}
