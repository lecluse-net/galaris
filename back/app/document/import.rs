//! An upload creates one independent revision. Expanding a ZIP is read-only.
use super::{
    create,
    data_lifecycle::{self, invalid},
    formats::Format,
};
use crate::core::{
    authorize,
    http::{ApiError, AppState},
    params::{stored_value, stored_value_in, stored_values_in},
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
pub(super) use convert::office_preview;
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
    attachments: Vec<(Uuid, Upload)>,
    size: usize,
}

impl Prepared {
    pub(super) async fn admit(&self, tx: &mut Tx<'_>) -> Result<(create::InitialSource<'_>, usize), ApiError> {
        let mut settings = stored_values_in(&mut **tx, &[
            "MEMORY_RESOURCE_MAX_BYTES", "DREAM_RESOURCE_SUMMARY_MIN_CHARS"
        ]).await?;
        let limit = data_lifecycle::source_limit(settings.remove("MEMORY_RESOURCE_MAX_BYTES").flatten());
        if self.size.max(self.source.len()) > limit {
            return Err(too_large(limit));
        }
        let minimum = data_lifecycle::summary_threshold(settings.remove("DREAM_RESOURCE_SUMMARY_MIN_CHARS").flatten());
        Ok((create::InitialSource {
            content: &self.source,
            search: &self.search,
            pending: self.search.chars().count() > minimum,
            key: None,
            fingerprint: None,
            work: None,
        }, limit))
    }

    pub(super) async fn finish(
        self,
        mut tx: Tx<'_>,
        id: Uuid,
        limit: usize,
        projection: &mut Value,
        facts: Vec<crate::core::events::Fact>,
    ) -> Result<(), ApiError> {
        if self.attachments.is_empty() {
            crate::core::events::commit(tx, facts).await?;
            return Ok(());
        }
        #[cfg(target_os = "linux")]
        {
            use super::attachment_metadata::upload::{register, stage_original, storage_error};
            use crate::core::storage::{DiskError, DiskIdentity, StagedFile, configured_file_root};
            let root = configured_file_root().ok_or_else(|| storage_error(DiskError::Unavailable))?;
            let disk = DiskIdentity::select(&mut tx, &root).await.map_err(storage_error)?;
            let mut uploads = Vec::new();
            let mut entries = Vec::new();
            for (file_id, file) in self.attachments {
                let (entry, staged) = stage_original(
                    &disk,
                    file_id,
                    file.name,
                    file.mime,
                    file.bytes,
                    limit as u64,
                )
                .await?;
                entries.push(entry);
                uploads.push((staged, disk.clone(), file_id));
            }
            register(&mut tx, id, entries.iter().zip(uploads.iter().map(|(file, _, _)| file))).await?;
            projection["metadata"]["document_attachments"] = serde_json::json!(entries);
            sqlx::query(
                "WITH current AS (
                   UPDATE public.documents SET metadata=$2 WHERE id=$1 RETURNING id,metadata
                 )
                 UPDATE public.document_revisions r SET metadata=c.metadata
                 FROM current c WHERE r.document_id=c.id AND r.revision=1",
            )
            .bind(id)
            .bind(&projection["metadata"])
            .execute(&mut *tx)
            .await?;
            crate::core::events::commit_with(tx, facts, move |tx| {
                StagedFile::commit_uploads(tx, uploads, storage_error)
            })
            .await
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (id, projection, limit);
            Err(invalid("Attachment storage is unavailable."))
        }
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
        stored_value(&state.pool, "MEMORY_RESOURCE_MAX_BYTES").await?,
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
    input.document_format = create::RequestedFormat::Native(format);
    create::managed(state, actor, headers, input, Some(prepared)).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Archive {
    import_from: Option<Reference>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Reference {
    pub(super) uri: String,
    pub(super) agent_id: i32,
}

impl Reference {
    pub(super) fn document(&self) -> Option<Uuid> {
        let path = self
            .uri
            .strip_prefix("document://")
            .or_else(|| self.uri.strip_prefix("data://"))?;
        Uuid::parse_str(path)
            .ok()
            .filter(|id| id.to_string() == path)
    }

    pub(super) async fn prepare_file(
        &self,
        state: &AppState,
        actor: &Actor,
    ) -> Result<(Format, Prepared), ApiError> {
        let limit = data_lifecycle::source_limit(
            stored_value(&state.pool, "MEMORY_RESOURCE_MAX_BYTES").await?,
        );
        let (name, mime, bytes) =
            crate::app::file_share::import_resource(state, actor, self.agent_id, &self.uri, limit)
                .await?;
        convert::prepare(state, Upload { name, mime, bytes }, limit).await
    }

    pub(super) async fn copy_document(
        &self,
        tx: &mut Tx<'_>,
        actor: &Actor,
        source_id: Uuid,
        destination: Uuid,
    ) -> Result<(Format, Prepared), ApiError> {
        let missing = || ApiError::new(StatusCode::NOT_FOUND, "Source document unavailable.");
        let limit = data_lifecycle::source_limit(
            stored_value_in(&mut **tx, "MEMORY_RESOURCE_MAX_BYTES").await?,
        );
        // Creation already locked the selected managed agent. Preserve the
        // human grant's precedence for attachment access, without loading
        // another managed agent's rights or reading the payload twice.
        let (kind, mut source, search, active, retained, hash, selected_agent) =
            sqlx::query_as::<_, (String, String, String, Option<Value>, Option<Value>, String, Option<i32>)>(
                "SELECT d.document_format,d.content,coalesce(d.search_text,''),d.metadata->'document_attachments',
                        d.metadata->'retained_document_attachments',d.content_hash,reader.agent_id
                 FROM public.documents d JOIN public.share_configs s ON s.id=d.share_id
                    AND s.resource_kind='document' AND s.deleted_at IS NULL
                 JOIN LATERAL (
                    SELECT e.agent_id FROM public.share_effective_access e
                    WHERE e.share_id=d.share_id AND (e.user_id=$2 OR e.agent_id=$3)
                    ORDER BY e.agent_id NULLS FIRST LIMIT 1
                 ) reader ON true
                 WHERE d.id=$1 AND d.deleted_at IS NULL AND d.provider_code='native'
                   AND d.content IS NOT NULL AND octet_length(d.content)<=$4
                   AND d.document_format IN ('text','data','mindmap')
                 FOR SHARE OF d",
            )
            .bind(source_id)
            .bind(actor.user.id)
            .bind(self.agent_id)
            .bind(limit as i64)
            .fetch_optional(&mut **tx)
            .await?
            .ok_or_else(missing)?;
        use sha2::{Digest, Sha256};
        if hex::encode(Sha256::digest(source.as_bytes())) != hash {
            return Err(invalid("Document content does not match its resource."));
        }
        let format = match kind.as_str() {
            "data" => {
                if !authorize::lock_any(
                    tx,
                    actor.user.id,
                    actor.role_id,
                    &["DATASET_READ", "DATASET_EDIT", "DATASET_ADMIN"],
                )
                .await?
                {
                    return Err(missing());
                }
                data_lifecycle::validate_source(tx, &source).await?;
                Format::Data
            }
            "text" if !self.uri.starts_with("data://") => Format::Text,
            "mindmap" if !self.uri.starts_with("data://") => Format::Mindmap,
            _ => return Err(missing()),
        };
        let mut size = source.len();
        let mut attachments = Vec::new();
        if !matches!(format, Format::Data) {
            use super::attachment_metadata::entries;
            let prefix = format!("document://{source_id}/attachments/");
            let active_count = active
                .as_ref()
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            let mut files: Vec<_> = entries(active).collect();
            if files.len() != active_count {
                return Err(missing());
            }
            files.extend(
                entries(retained).filter(|item| source.contains(&format!("{prefix}{}", item.id))),
            );
            if files.len() > 50 {
                return Err(invalid("A document accepts at most 50 attachments."));
            }
            #[cfg(target_os = "linux")]
            if !files.is_empty() {
                use super::attachment_metadata::stored;
                let rows = stored::lock(tx, source_id, actor.user.id, selected_agent, &files).await?;
                let volume = stored::Volume::select(tx).await.map_err(|_| missing())?;
                for item in files {
                    let file = rows.get(&item.id).ok_or_else(missing)?;
                    let len = usize::try_from(file.size_bytes).map_err(|_| missing())?;
                    size = size
                        .checked_add(len)
                        .filter(|n| *n <= limit)
                        .ok_or_else(|| too_large(limit))?;
                    let bytes = volume.read(file).await.map_err(|_| missing())?;
                    let id = Uuid::new_v4();
                    source = source.replace(
                        &format!("{prefix}{}", item.id),
                        &format!("document://{destination}/attachments/{id}"),
                    );
                    attachments.push((id, Upload {
                        name: file.name.clone(),
                        mime: file.media_type.clone(),
                        bytes,
                    }));
                }
            }
            #[cfg(not(target_os = "linux"))]
            if !files.is_empty() {
                return Err(missing());
            }
        }
        Ok((
            format,
            Prepared {
                source,
                search,
                attachments,
                size,
            },
        ))
    }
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
