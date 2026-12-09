//! Resolve a native Text attachment without lending it an independent authority.

use std::borrow::Cow;

use axum::{
    Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::Response,
    routing::get,
};
use serde::Deserialize;
use sqlx::FromRow;
use uuid::Uuid;

use crate::core::{
    authorize,
    http::{
        ApiError, AppState,
        file_response::{self, Disposition, Representation},
    },
    storage::{DiskIdentity, configured_file_root, file_key},
    user::Actor,
};

const ACCESS: &[&str] = &["DOCUMENT_ACCESS", "DOCUMENT_EDIT", "DOCUMENT_ADMIN"];

pub(super) fn routes() -> Router<AppState> {
    Router::new().route(
        "/api/documents/{document_id}/attachments/{attachment_id}",
        get(read),
    )
}

#[derive(Deserialize)]
struct ReadQuery {
    agent_id: Option<i32>,
    #[serde(default)]
    preview: bool,
}

#[derive(FromRow)]
struct Attachment {
    allowed: bool,
    name: Option<String>,
    media_type: Option<String>,
    size_bytes: Option<i64>,
    sha256: Option<String>,
    storage_key: Option<String>,
}

async fn read(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path((document, attachment)): Path<(Uuid, Uuid)>,
    Query(input): Query<ReadQuery>,
) -> Result<Response, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, ACCESS).await?;
    if input.agent_id.is_some_and(|id| id < 1) {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid agent identity",
        ));
    }
    let mut db = state.pool.begin().await?;
    if !authorize::lock_any(&mut db, actor.user.id, actor.role_id, ACCESS).await? {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Document access denied",
        ));
    }
    let (global, _) = super::source::scope(&mut db, &actor, input.agent_id, false).await?;
    let global = global
        && authorize::lock_any(&mut db, actor.user.id, actor.role_id, &["AGENT_MANAGE_ALL"])
            .await?;
    let file = sqlx::query_as::<_, Attachment>(concat!(
        include_str!("access.sql"),
        "SELECT a.allowed, f.name, f.media_type, f.size_bytes, f.sha256, f.storage_key
         FROM access a
         LEFT JOIN LATERAL (
           SELECT f.name, f.media_type, f.size_bytes, f.sha256, f.storage_key
           FROM public.documents d
           JOIN public.document_attachments da ON da.document_id=d.id AND da.id=$7
           JOIN public.files f ON f.id=da.id
           WHERE d.id=a.id AND a.allowed AND a.document_format='text'
             AND d.provider_code='native' AND d.deleted_at IS NULL
             AND f.backend='disk' AND f.deleted_at IS NULL AND f.purged_at IS NULL
             AND (d.metadata->'document_attachments' @> jsonb_build_array(jsonb_build_object('id',$7::uuid::text))
               OR d.metadata->'retained_document_attachments' @> jsonb_build_array(jsonb_build_object('id',$7::uuid::text)))
           FOR SHARE OF d, da, f
         ) f ON true"
    ))
    .bind(document)
    .bind(actor.user.id)
    .bind(input.agent_id)
    .bind(false) // Process administrators never get a Text override.
    .bind(global)
    .bind(false) // No fallback from a human to any managed Agent.
    .bind(attachment)
    .fetch_optional(&mut *db)
    .await?
    .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Document not found"))?;
    if !file.allowed {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Document access denied",
        ));
    }
    let (Some(name), Some(media_type), Some(size), Some(sha256), Some(key)) = (
        file.name,
        file.media_type,
        file.size_bytes,
        file.sha256,
        file.storage_key,
    ) else {
        return Err(not_found());
    };
    if input.preview {
        return Err(ApiError::new(
            StatusCode::NOT_IMPLEMENTED,
            "Attachment preview conversion is unavailable",
        ));
    }
    let size = u64::try_from(size).map_err(|_| not_found())?;
    if key != file_key(attachment) {
        return Err(not_found());
    }
    let root = configured_file_root().ok_or_else(not_found)?;
    let store = DiskIdentity::select(&mut db, &root)
        .await
        .map_err(storage_error)?;
    let descriptor = store
        .open_for_stream(attachment, size)
        .await
        .map_err(storage_error)?;
    db.commit().await?;
    let mime = if media_type.starts_with("text/") && !media_type.contains(';') {
        Cow::Owned(format!("{media_type}; charset=utf-8"))
    } else {
        Cow::Borrowed(media_type.as_str())
    };
    file_response::serve(
        tokio::fs::File::from_std(descriptor),
        Representation {
            name: &name,
            media_type: &mime,
            size,
            sha256: &sha256,
            disposition: Disposition::Inline,
            // Direct navigation has neither scripts nor the application's origin.
            // Keep the declarative SVG styles/animations used by the editor.
            content_security_policy: Some(
                "sandbox; default-src 'none'; style-src 'unsafe-inline'; img-src data:",
            ),
        },
        &headers,
    )
    .await
}

fn not_found() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "Document attachment not found")
}

fn storage_error(error: crate::core::storage::DiskError) -> ApiError {
    match error {
        crate::core::storage::DiskError::Database(cause) => cause.into(),
        cause => {
            tracing::warn!(error_kind=?std::mem::discriminant(&cause), "Document attachment storage unavailable");
            not_found()
        }
    }
}
