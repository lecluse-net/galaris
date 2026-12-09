//! A logical path belongs to the document, not to any user's library tree.

use axum::{
    Json, Router,
    extract::{Path, State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
    routing::patch,
};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::core::{
    http::{ApiError, AppState},
    user::Actor,
    websocket,
};

use super::{data_lifecycle::scoped_transaction, managed_write, safety::safe_text};

const EDIT: &[&str] = &["DOCUMENT_EDIT", "DOCUMENT_ADMIN"];

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/api/documents/{document_id}/folder", patch(relocate))
}

#[derive(Deserialize)]
struct Move {
    expected_revision: i32,
    expected_lock_version: Option<i32>,
    #[serde(default)]
    folder: String,
}

pub(super) fn normalize(value: &str) -> Result<String, ApiError> {
    if value.chars().count() > 500 || value.contains('\0') {
        return Err(invalid("Invalid document folder"));
    }
    let value = value.replace('\\', "/");
    let parts: Vec<&str> = value
        .split('/')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect();
    if parts.iter().any(|part| matches!(*part, "." | "..")) {
        return Err(invalid("A document folder cannot contain '.' or '..'."));
    }
    Ok(parts.join("/"))
}

fn invalid(message: &'static str) -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, message)
}

fn denied() -> ApiError {
    ApiError::new(StatusCode::FORBIDDEN, "Document write access denied.")
}

async fn relocate(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    body: Result<Json<Move>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let Json(input) = body.map_err(|_| invalid("Invalid document folder update."))?;
    if input.expected_revision < 1
        || input
            .expected_lock_version
            .is_some_and(|version| version < 1)
    {
        return Err(invalid("Invalid document revision or lock version."));
    }
    let folder = normalize(&input.folder)?;
    if !safe_text(&folder) {
        return Err(invalid(
            "The document folder contains unsupported sensitive text.",
        ));
    }
    let mut tx = scoped_transaction(&state, &actor, &headers, EDIT, true).await?;
    // Match other Document writes: the policy and its source stay locked
    // until the applied version and realtime notice commit together.
    let (revision, lock_version): (i32, i32) = sqlx::query_as(
        "SELECT d.revision,d.lock_version FROM public.documents d
         JOIN public.share_configs s ON s.id=d.share_id AND s.resource_kind='document'
         WHERE d.id=$1 AND d.deleted_at IS NULL AND s.deleted_at IS NULL FOR UPDATE OF d,s",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(denied)?;
    let writer = managed_write::find(&mut tx, &actor, id, true)
        .await?
        .ok_or_else(denied)?;
    if input.expected_revision != revision
        || input
            .expected_lock_version
            .is_some_and(|version| version != lock_version)
    {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "The document changed while it was being edited; reload and retry.",
        ));
    }
    let version = sqlx::query_scalar::<_, i32>(
        "WITH proposed AS (
           SELECT CASE WHEN $2::text='' THEN metadata-'document_path'
                  ELSE jsonb_set(metadata,'{document_path}',to_jsonb($2::text)) END AS metadata
           FROM public.documents WHERE id=$1
         )
         UPDATE public.documents d SET metadata=p.metadata,
                lock_version=d.lock_version+1,updated_at=clock_timestamp(),updated_by=$3
         FROM proposed p WHERE d.id=$1 AND d.metadata IS DISTINCT FROM p.metadata
         RETURNING d.lock_version",
    )
    .bind(id)
    .bind(folder)
    .bind(actor.user.id)
    .fetch_optional(&mut *tx)
    .await?;
    let output = writer.public(&mut tx, id).await?;
    if let Some(version) = version {
        websocket::notify(&mut tx, "document.update", None, json!({
            "id":id, "node_kind":"document", "owner_agent_id":output["owner_agent_id"],
            "owner_user_id":output["owner_user_id"], "revision":revision, "lock_version":version,
            "media_type":output["media_type"], "content_profile":output["content_profile"],
            "content_profile_version":output["content_profile_version"],
        })).await?;
    }
    tx.commit().await?;
    Ok(Json(output))
}
