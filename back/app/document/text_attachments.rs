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
    let mut name = entry.name;
    let mut media_type = entry.media_type;
    let mut file = tokio::fs::File::from_std(descriptor);
    if preview && name.contains('.') {
        if crate::app::plugin::preview_matches(&state.pool, &name).await.unwrap_or_else(|error| {
            tracing::warn!(?error, "Preview plugins unavailable");
            false
        }) {
            use tokio::io::AsyncSeekExt;
            let utf8 = utf8_contents(&mut file)
                .await
                .map_err(|_| ApiError::internal())?;
            file.rewind().await.map_err(|_| ApiError::internal())?;
            if utf8 {
                name = "preview.txt".into();
                media_type = "text/plain".into();
            }
        }
    }
    let mime = if media_type.starts_with("text/") && !media_type.contains(';') {
        Cow::Owned(format!("{media_type}; charset=utf-8"))
    } else {
        Cow::Borrowed(media_type.as_str())
    };
    file_response::serve(
        file,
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

/// Carry an incomplete UTF-8 code point to the next read. The buffer only
/// controls I/O granularity. An invalid attachment keeps its original type.
async fn utf8_contents(reader: &mut (impl tokio::io::AsyncRead + Unpin)) -> std::io::Result<bool> {
    use tokio::io::AsyncReadExt;
    let mut buffer = vec![0; 64 * 1024];
    let mut pending = 0;
    loop {
        let count = reader.read(&mut buffer[pending..]).await?;
        if count == 0 {
            return Ok(pending == 0);
        }
        let end = pending + count;
        match std::str::from_utf8(&buffer[..end]) {
            Ok(_) => pending = 0,
            Err(error) if error.error_len().is_none() => {
                let start = error.valid_up_to();
                buffer.copy_within(start..end, 0);
                pending = end - start;
            }
            Err(_) => return Ok(false),
        }
    }
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn preview_validates_utf8_across_buffers_and_checks_the_final_byte() {
        let mut bytes = vec![b'a'; 65_535];
        bytes.extend("🧪".as_bytes());
        assert!(super::utf8_contents(&mut &bytes[..]).await.unwrap());
        assert!(
            !super::utf8_contents(&mut &bytes[..bytes.len() - 1])
                .await
                .unwrap()
        );
        bytes.push(0xFF);
        assert!(!super::utf8_contents(&mut &bytes[..]).await.unwrap());
    }
}
