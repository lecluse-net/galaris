//! Stream a Document attachment under the same authorization as its metadata.

use std::borrow::Cow;

use axum::{
    Router,
    extract::{Path, Query, State, rejection::QueryRejection},
    http::{HeaderMap, StatusCode},
    response::Response,
    routing::get,
};
use serde::Deserialize;
use uuid::Uuid;

use crate::core::{
    authorize,
    http::{
        ApiError, AppState,
        file_response::{self, Disposition, Representation},
    },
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
    preview: Option<String>,
}

async fn read(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path((document, attachment)): Path<(Uuid, Uuid)>,
    query: Result<Query<ReadQuery>, QueryRejection>,
) -> Result<Response, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, ACCESS).await?;
    let Query(input) = query.map_err(|_| {
        ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid attachment query")
    })?;
    let preview = crate::core::http::query_flag(input.preview.as_deref())?.unwrap_or(false);
    let (entry, descriptor, size, sha256) = super::attachment_metadata::open(
        &state, &actor, &headers, document, attachment, input.agent_id,
    ).await?;
    // With no matching converter the original file is the preview. The
    // coexistence proxy keeps plugin conversion requests on their Python host.
    let name = entry.name;
    let media_type = entry.media_type;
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
            disposition: if preview { Disposition::Attachment } else { Disposition::Inline },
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
