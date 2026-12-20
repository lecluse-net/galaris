//! A logical path belongs to the document, not to any user's library tree.

use axum::{
    Json, Router,
    extract::{Path, State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
    routing::patch,
};
use serde::Deserialize;
use serde_json::Value;
use uuid::Uuid;

use crate::core::{
    http::{ApiError, AppState},
    user::Actor,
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
    let output = input.apply(&mut tx, &actor, id, &folder).await?;
    tx.commit().await?;
    super::after_document_updates(&state.pool, &[id], actor.user.id).await;
    Ok(Json(output))
}

impl Move {
    async fn apply(
        self,
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        actor: &Actor,
        id: Uuid,
        folder: &str,
    ) -> Result<Value, ApiError> {
        let head = managed_write::lock_head(tx, id).await?.ok_or_else(denied)?;
        let writer = managed_write::find(tx, actor, id, true)
            .await?
            .ok_or_else(denied)?;
        if self.expected_revision != head.revision
            || self
                .expected_lock_version
                .is_some_and(|version| version != head.lock_version)
        {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "The document changed while it was being edited; reload and retry.",
            ));
        }
        sqlx::query(
            "WITH proposed AS (
               SELECT CASE WHEN $2::text='' THEN metadata-'document_path'
                      ELSE jsonb_set(metadata,'{document_path}',to_jsonb($2::text)) END AS metadata
               FROM public.documents WHERE id=$1
             )
             UPDATE public.documents d SET metadata=p.metadata,
                    lock_version=d.lock_version+1,updated_at=clock_timestamp(),updated_by=$3
             FROM proposed p WHERE d.id=$1 AND d.metadata IS DISTINCT FROM p.metadata
             ",
        )
        .bind(id)
        .bind(folder)
        .bind(actor.user.id)
        .execute(&mut **tx)
        .await?;
        let output = writer.public(tx, id).await?;
        // update_item also refreshes observers on a repeated move at the
        // current version. The lock and content revision remain unchanged.
        super::realtime::publish_public(tx, &output).await?;
        Ok(output)
    }
}
