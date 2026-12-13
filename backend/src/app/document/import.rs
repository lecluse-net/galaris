//! An upload creates one independent revision. Expanding a ZIP is read-only.
use super::{
    create,
    data_lifecycle::{self, invalid},
    formats::Format,
};
use crate::core::{
    authorize,
    http::{ApiError, AppState},
    params::stored_value_in,
    user::Actor,
};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Multipart, State},
    http::{HeaderMap, StatusCode},
    response::Response,
    routing::post,
};
use serde::Deserialize;
use serde_json::Value;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

mod archive;
mod convert;
mod maps;
#[cfg(test)]
pub(super) mod tests;

const EDIT: &[&str] = &["DOCUMENT_EDIT"];
type Tx<'a> = Transaction<'a, Postgres>;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/documents/import", post(upload))
        .route("/api/documents/import-archive", post(expand))
        .layer(DefaultBodyLimit::disable())
}

struct Upload {
    name: String,
    mime: String,
    bytes: Vec<u8>,
}

pub(super) struct Prepared {
    pub(super) source: String,
    search: String,
    original: Option<Upload>,
    size: usize,
}

impl Prepared {
    pub(super) async fn finish(
        self,
        tx: &mut Tx<'_>,
        id: Uuid,
        projection: &mut Value,
    ) -> Result<(), ApiError> {
        let limit = data_lifecycle::source_limit(
            stored_value_in(&mut **tx, "MEMORY_RESOURCE_MAX_BYTES").await?,
        );
        if self.size.max(self.source.len()) > limit {
            return Err(too_large(limit));
        }
        let pending = self.search.chars().count() > data_lifecycle::summary_min_chars(tx).await?;
        sqlx::query("UPDATE public.documents SET search_text=$2,summary_pending=$3 WHERE id=$1")
            .bind(id)
            .bind(self.search)
            .bind(pending)
            .execute(&mut **tx)
            .await?;
        if let Some(original) = self.original {
            #[cfg(target_os = "linux")]
            super::attachment_metadata::upload::attach_original(
                tx,
                id,
                projection,
                original.name,
                original.mime,
                original.bytes,
                limit as u64,
            )
            .await?;
            #[cfg(not(target_os = "linux"))]
            {
                let _ = (projection, original);
                return Err(invalid("Attachment storage is unavailable."));
            }
        }
        Ok(())
    }
}

fn too_large(limit: usize) -> ApiError {
    invalid(format!(
        "Document exceeds the configured {limit}-byte resource quota"
    ))
}

async fn parts(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    mut form: Multipart,
) -> Result<(Vec<u8>, Option<Upload>, usize), ApiError> {
    authorize::require_any(&state.pool, actor, headers, EDIT).await?;
    if headers
        .get("x-editorial-profile-version")
        .and_then(|v| v.to_str().ok())
        != Some("1")
    {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "Editorial HTML profile 1 is required. Reload the application and preserve your draft before retrying.",
        ));
    }
    let limit = data_lifecycle::source_limit(
        stored_value_in(&state.pool, "MEMORY_RESOURCE_MAX_BYTES").await?,
    );
    let malformed = || invalid("Expected import data and one source file.");
    let (mut data, mut file) = (None, None);
    while let Some(mut part) = form.next_field().await.map_err(|_| malformed())? {
        let is_file = match part.name() {
            Some("data") if data.is_none() && part.file_name().is_none() => false,
            Some("file") if file.is_none() && part.file_name().is_some() => true,
            _ => return Err(malformed()),
        };
        let bound = if is_file { limit } else { 64 * 1024 };
        let mut bytes = Vec::new();
        while let Some(chunk) = part.chunk().await.map_err(|_| malformed())? {
            if chunk.len() > bound - bytes.len() {
                return Err(too_large(bound));
            }
            bytes.extend_from_slice(&chunk);
        }
        if is_file {
            let name = part
                .file_name()
                .unwrap_or_default()
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or_default()
                .to_owned();
            let mime = part
                .content_type()
                .unwrap_or("application/octet-stream")
                .split(';')
                .next()
                .unwrap_or_default()
                .trim()
                .to_ascii_lowercase();
            file = Some(Upload { name, mime, bytes });
        } else {
            data = Some(bytes);
        }
    }
    Ok((data.ok_or_else(malformed)?, file, limit))
}

async fn upload(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    form: Multipart,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let (data, file, limit) = parts(&state, &actor, &headers, form).await?;
    let mut input: create::Input =
        serde_json::from_slice(&data).map_err(|_| invalid("Invalid document creation"))?;
    let file = file.ok_or_else(|| invalid("An uploaded file is required."))?;
    let (format, prepared) = convert::prepare(&state, file, limit).await?;
    input.document_format = format;
    create::managed(state, actor, headers, input, Some(prepared)).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Archive {
    import_from: Option<Reference>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reference {
    uri: String,
    agent_id: i32,
}

async fn expand(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    form: Multipart,
) -> Result<Response, ApiError> {
    let (data, file, limit) = parts(&state, &actor, &headers, form).await?;
    let data: Archive =
        serde_json::from_slice(&data).map_err(|_| invalid("Invalid archive import."))?;
    let bytes = match (file, data.import_from) {
        (Some(file), None) => file.bytes,
        (None, Some(reference)) => {
            archive::read(&state, &actor, &headers, reference, limit).await?
        }
        _ => {
            return Err(invalid(
                "Choose either an uploaded archive or a source resource",
            ));
        }
    };
    let response = tokio::task::spawn_blocking(move || archive::expand(bytes, limit))
        .await
        .map_err(|_| ApiError::internal())??;
    let mut tx = state.pool.begin().await?;
    actor.lock_grant(&mut tx, &headers, EDIT).await?;
    tx.commit().await?;
    Ok(response)
}
