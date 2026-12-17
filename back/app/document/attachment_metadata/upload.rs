//! Document upload. Stream to an anonymous inode without holding DB resources.
//! Publish the immutable bytes only after rechecking the live policy and manifest.

use super::{
    changes::{EditContext, writable},
    *,
};
use crate::core::{
    events::{self, Fact},
    http::file_response::source_code,
    params::stored_value_in,
    storage::{DiskError, DiskIdentity, StagedFile, configured_file_root, display_name, file_key},
};
use axum::extract::{DefaultBodyLimit, Multipart};
use image::{ImageFormat, ImageReader, Limits};
use serde_json::json;
use std::{
    fs::File,
    io::{BufReader, Seek},
};

mod pasted;
mod web;
pub(in crate::app::document) use web::{fetch_web, link_url};

pub(in crate::app::document) fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/documents/{document_id}/attachments",
            axum::routing::post(add),
        )
        .layer(DefaultBodyLimit::disable())
        .merge(pasted::routes())
}

fn invalid(message: &'static str) -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, message)
}

fn storage_error(error: DiskError) -> ApiError {
    match error {
        DiskError::Database(cause) => cause.into(),
        _ => ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Attachment storage unavailable",
        ),
    }
}

fn manifest_error() -> ApiError {
    ApiError::new(StatusCode::CONFLICT, "Invalid attachment manifest")
}

fn too_large(limit: u64) -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        format!("The attachment exceeds the {limit}-byte limit."),
    )
}

struct Destination<'a> {
    state: &'a AppState,
    actor: &'a Actor,
    headers: &'a HeaderMap,
    document: Uuid,
    agent: Option<i32>,
    pasted: bool,
}

impl Destination<'_> {
    async fn admit(
        &self,
    ) -> Result<(Transaction<'static, Postgres>, Value, DiskIdentity, u64), ApiError> {
        let Self {
            state,
            actor,
            headers,
            document,
            agent,
            pasted,
        } = *self;
        let mut tx = super::super::data_lifecycle::scoped_transaction(
            state,
            actor,
            headers,
            &["DOCUMENT_EDIT"],
            true,
        )
        .await?;
        if !actor.web_session {
            actor.lock_identity(&mut tx, headers).await?;
        }
        if let Some(agent) = agent.filter(|id| *id > 0) {
            super::super::create::lock_managed_agent(&mut tx, actor, agent).await?;
        }
        let mut metadata = writable(&mut tx, actor, document, agent).await?;
        if pasted
            && !sqlx::query_scalar::<_, bool>(
                "SELECT NOT deletion_protected AND document_format NOT IN ('dataset','process')
         FROM public.documents WHERE id=$1",
            )
            .bind(document)
            .fetch_one(&mut *tx)
            .await?
        {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "Document edit access required",
            ));
        }
        let manifest = metadata
            .as_object_mut()
            .ok_or_else(manifest_error)?
            .entry("document_attachments")
            .or_insert_with(|| json!([]))
            .as_array()
            .ok_or_else(manifest_error)?;
        if manifest.len() >= 50 {
            return Err(invalid("A document accepts at most 50 attachments."));
        }
        let root = configured_file_root().ok_or_else(|| storage_error(DiskError::Unavailable))?;
        let disk = DiskIdentity::select(&mut tx, &root)
            .await
            .map_err(storage_error)?;
        let limit = super::super::data_lifecycle::source_limit(
            stored_value_in(&mut *tx, "MEMORY_RESOURCE_MAX_BYTES").await?,
        );
        Ok((tx, metadata, disk, limit as u64))
    }

    async fn publish(&self, entry: Entry, staged: StagedFile) -> Result<Json<Entry>, ApiError> {
        let (mut tx, mut metadata, disk, limit) = self.admit().await?;
        if staged.size() > limit {
            return Err(too_large(limit));
        }
        metadata["document_attachments"]
            .as_array_mut()
            .ok_or_else(manifest_error)?
            .push(json!(&entry));
        register(&mut tx, self.document, &entry, &staged).await?;
        changes::save(&mut tx, self.document, metadata, self.actor.user.id).await?;
        let mut facts = vec![Fact::DocumentAttachmentAdded];
        if self.pasted {
            facts.push(Fact::DocumentImageImported);
        }
        let id = entry.id;
        events::commit_with(tx, facts, move |tx| {
            StagedFile::commit_uploads(tx, [(staged, disk, id)], storage_error)
        }).await?;
        super::super::after_document_updates(
            &self.state.pool,
            &[self.document],
            self.actor.user.id,
        )
        .await;
        Ok(Json(entry))
    }
}

async fn add(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(document): Path<Uuid>,
    Query(scope): Query<EditContext>,
    mut input: Multipart,
) -> Result<(StatusCode, Json<Entry>), ApiError> {
    let destination = Destination {
        state: &state,
        actor: &actor,
        headers: &headers,
        document,
        agent: scope.actor_agent_id,
        pasted: false,
    };
    let (tx, _, disk, limit) = destination.admit().await?;
    tx.commit().await?;
    let bad_file = || invalid("Expected one uploaded file.");
    let mut field = input
        .next_field()
        .await
        .map_err(|_| bad_file())?
        .filter(|f| f.name() == Some("file") && f.file_name().is_some())
        .ok_or_else(bad_file)?;
    let id = Uuid::new_v4();
    let raw = field
        .file_name()
        .unwrap_or_default()
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default();
    let name = if raw.trim().is_empty() {
        id.to_string()
    } else {
        let short: String = raw.trim().chars().take(500).collect();
        display_name(&short).ok_or_else(|| invalid("Invalid file name."))?
    };
    let declared = field.content_type().unwrap_or_default().to_owned();
    let mut staged = disk.stage(limit).await.map_err(storage_error)?;
    let mut prefix = Vec::new();
    while let Some(bytes) = field.chunk().await.map_err(|_| bad_file())? {
        if staged.size() + bytes.len() as u64 > limit {
            return Err(too_large(limit));
        }
        prefix.extend_from_slice(&bytes[..bytes.len().min(8192 - prefix.len())]);
        staged.write(&bytes).await.map_err(storage_error)?;
    }
    drop(field);
    if input.next_field().await.map_err(|_| bad_file())?.is_some() {
        return Err(bad_file());
    }
    let media_type = media(&name, &declared, &prefix, &mut staged).await?;
    let entry = Entry {
        id,
        memory_item_id: None,
        name,
        media_type,
        size_bytes: staged.size(),
        created_at: Utc::now(),
    };
    Ok((
        StatusCode::CREATED,
        destination.publish(entry, staged).await?,
    ))
}

async fn register(
    tx: &mut Transaction<'_, Postgres>,
    document: Uuid,
    entry: &Entry,
    staged: &StagedFile,
) -> Result<(), ApiError> {
    let id = entry.id;
    sqlx::query(
        "INSERT INTO public.files(id,name,original_name,media_type,size_bytes,sha256,backend,storage_key)
         VALUES($1,$2,$2,$3,$4,$5,'disk',$6)"
    ).bind(id).bind(&entry.name).bind(&entry.media_type).bind(entry.size_bytes as i64)
        .bind(staged.sha256()).bind(file_key(id)).execute(&mut **tx).await?;
    sqlx::query("INSERT INTO public.file_aliases(id,file_id,uri) VALUES(gen_random_uuid(),$1,$2)")
        .bind(id).bind(format!("document://{document}/attachments/{id}")).execute(&mut **tx).await?;
    sqlx::query("INSERT INTO public.document_attachments(id,document_id,active) VALUES($1,$2,true)")
        .bind(id).bind(document).execute(&mut **tx).await?;
    Ok(())
}

/// Keep the imported original in revision one. A subsequent attachment edit
/// would leave a window in which the source document exists without its bytes.
pub(in crate::app::document) async fn attach_original(
    tx: &mut Transaction<'_, Postgres>,
    document: Uuid,
    projection: &mut Value,
    name: String,
    mime: String,
    bytes: Vec<u8>,
    limit: u64,
) -> Result<(), ApiError> {
    let id = Uuid::new_v4();
    let name = display_name(&name).ok_or_else(|| invalid("Invalid file name."))?;
    let root = configured_file_root().ok_or_else(|| storage_error(DiskError::Unavailable))?;
    let disk = DiskIdentity::select(tx, &root).await.map_err(storage_error)?;
    let mut staged = disk.stage(limit).await.map_err(storage_error)?;
    staged.write(&bytes).await.map_err(storage_error)?;
    let media_type = media(&name, &mime, &bytes[..bytes.len().min(8192)], &mut staged).await?;
    let entry = Entry {
        id, memory_item_id: None, name, media_type, size_bytes: staged.size(), created_at: Utc::now(),
    };
    register(tx, document, &entry, &staged).await?;
    projection["metadata"]["document_attachments"] = json!([entry]);
    sqlx::query("UPDATE public.documents SET metadata=$2 WHERE id=$1")
        .bind(document).bind(&projection["metadata"]).execute(&mut **tx).await?;
    sqlx::query("UPDATE public.document_revisions SET metadata=$2 WHERE document_id=$1 AND revision=1")
        .bind(document).bind(&projection["metadata"]).execute(&mut **tx).await?;
    let disk = DiskIdentity::select(tx, &root).await.map_err(storage_error)?;
    staged.publish(disk, id).await.map_err(storage_error)
}

pub(crate) async fn media(name: &str, declared: &str, prefix: &[u8], staged: &mut StagedFile) -> Result<String, ApiError> {
    let mime = declared.split(';').next().unwrap_or_default().trim().to_ascii_lowercase();
    let guessed = mime_guess::from_path(name).first_raw().unwrap_or("application/octet-stream");
    let mime = match mime.as_str() {
        "" | "application/octet-stream" => guessed,
        other => other,
    };
    if mime.len() > 255 || mime.chars().any(char::is_control) || mime == "application/x-msdownload" {
        return Err(invalid("This attachment type is not accepted."));
    }
    let bytes = prefix.trim_ascii_start().to_ascii_lowercase();
    if source_code(name, mime) {
        return Ok(if source_code(name, "") {
            match guessed {
                "application/octet-stream" => "text/plain",
                value if value.starts_with("image/") || value.starts_with("audio/") || value.starts_with("video/") => "text/plain",
                other => other,
            }
        } else { mime }.to_owned());
    }
    if bytes.starts_with(b"#!") {
        return Ok("text/plain".to_owned());
    }
    if matches!(mime, "text/html" | "application/xhtml+xml")
        || bytes.starts_with(b"<!doctype html") || bytes.starts_with(b"<html")
    {
        return Ok("text/html".to_owned());
    }
    if mime == "image/svg+xml" {
        return Ok(mime.to_owned());
    }
    if bytes.starts_with(b"<script") || bytes.starts_with(b"<svg")
        || bytes.starts_with(b"<?xml") && bytes.windows(4).any(|s| s == b"<svg")
    {
        return Err(invalid("This active attachment type is not accepted."));
    }
    if mime.starts_with("image/") {
        let reader = staged.reader().await.map_err(storage_error)?;
        let mime = mime.to_owned();
        return tokio::task::spawn_blocking(move || {
            validate_raster(reader, &mime)?;
            Ok(mime)
        }).await.map_err(|_| ApiError::internal())?;
    }
    Ok(mime.to_owned())
}

fn validate_raster(mut file: File, mime: &str) -> Result<(), ApiError> {
    let unsupported = || invalid("Invalid or unsupported raster attachment.");
    let dimensions = |w: u32, h: u32| {
        if w.max(h) > 16_000 || u64::from(w) * u64::from(h) > 40_000_000 {
            return Err(unsupported());
        }
        Ok(())
    };
    if mime == "image/gif" {
        let mut reader = gif::DecodeOptions::new().read_info(BufReader::new(file))
            .map_err(|_| unsupported())?;
        dimensions(reader.width().into(), reader.height().into())?;
        reader.read_next_frame().map_err(|_| unsupported())?.ok_or_else(unsupported)?;
        return Ok(());
    }
    let format = match mime {
        "image/png" => ImageFormat::Png,
        "image/jpeg" => ImageFormat::Jpeg,
        "image/webp" => ImageFormat::WebP,
        _ => return Err(unsupported()),
    };
    let (width, height) = ImageReader::with_format(BufReader::new(&mut file), format)
        .into_dimensions().map_err(|_| unsupported())?;
    dimensions(width, height)?;
    file.rewind().map_err(|_| unsupported())?;
    let mut reader = ImageReader::with_format(BufReader::new(file), format);
    let mut limits = Limits::default();
    limits.max_alloc = Some(160_000_000);
    reader.limits(limits);
    reader.decode().map_err(|_| unsupported())?;
    Ok(())
}
