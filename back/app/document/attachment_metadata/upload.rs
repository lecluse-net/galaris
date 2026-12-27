//! Document upload. Stream to an anonymous inode without holding DB resources.
//! Publish the immutable bytes only after rechecking the live policy and manifest.

use super::{
    changes::{EditContext, writable},
    *,
};
use crate::core::{
    events::{self, Fact},
    http::file_response::source_code,
    storage::{DiskError, DiskIdentity, StagedFile, configured_file_root, display_name},
};
use axum::extract::{DefaultBodyLimit, Multipart};
use image::{ImageFormat, ImageReader, Limits};
use serde_json::json;
use std::{
    fs::File,
    io::BufReader,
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

pub(in crate::app::document) fn storage_error(error: DiskError) -> ApiError {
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
        let mut metadata = writable(&mut tx, actor, document, agent, pasted).await?;
        metadata
            .as_object_mut()
            .ok_or_else(manifest_error)?
            .entry("document_attachments")
            .or_insert_with(|| json!([]))
            .as_array()
            .ok_or_else(manifest_error)?;
        let root = configured_file_root().ok_or_else(|| storage_error(DiskError::Unavailable))?;
        let (disk, quota) = DiskIdentity::select_with_limit(&mut tx, &root)
            .await
            .map_err(storage_error)?;
        let limit = super::super::data_lifecycle::source_limit(quota);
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
        register(&mut tx, self.document, [(&entry, &staged)]).await?;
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
    let mut field = loop {
        let field = input
            .next_field()
            .await
            .map_err(|_| bad_file())?
            .ok_or_else(bad_file)?;
        if field.name() == Some("file") && field.file_name().is_some() {
            break field;
        }
    };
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
        display_name(&raw).ok_or_else(|| invalid("Invalid file name."))?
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
    while input.next_field().await.map_err(|_| bad_file())?.is_some() {}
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

pub(in crate::app::document) async fn register<'a>(
    tx: &mut Transaction<'_, Postgres>,
    document: Uuid,
    uploads: impl IntoIterator<Item = (&'a Entry, &'a StagedFile)>,
) -> Result<(), ApiError> {
    use crate::core::storage::FileRegistration;

    let manifests: Vec<_> = uploads.into_iter()
        .map(|(entry, staged)| (entry, staged.size(), staged.sha256()))
        .collect();
    let files: Vec<_> = manifests.iter().map(|(entry, size, hash)| {
        let id = entry.id;
        let file = FileRegistration {
            id,
            name: &entry.name,
            media_type: &entry.media_type,
            size_bytes: *size,
            sha256: hash,
            created_by: None,
        };
        (file, format!("document://{document}/attachments/{id}"))
    }).collect();
    FileRegistration::register_many(tx, &files).await?;
    let ids: Vec<_> = files.iter().map(|(file, _)| file.id).collect();
    sqlx::query(
        "INSERT INTO public.document_attachments(id,document_id,active)
         SELECT id,$2,true FROM unnest($1::uuid[]) AS items(id)",
    )
    .bind(ids)
    .bind(document)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Keep the imported original in revision one. A subsequent attachment edit
/// would leave a window in which the source document exists without its bytes.
pub(in crate::app::document) async fn stage_original(
    disk: &DiskIdentity,
    id: Uuid,
    name: String,
    mime: String,
    bytes: Vec<u8>,
    limit: u64,
) -> Result<(Entry, StagedFile), ApiError> {
    let name = display_name(&name).ok_or_else(|| invalid("Invalid file name."))?;
    let mut staged = disk.stage(limit).await.map_err(storage_error)?;
    staged.write(&bytes).await.map_err(storage_error)?;
    let media_type = media(&name, &mime, &bytes[..bytes.len().min(8192)], &mut staged).await?;
    let entry = Entry {
        id, memory_item_id: None, name, media_type, size_bytes: staged.size(), created_at: Utc::now(),
    };
    Ok((entry, staged))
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
        if matches!(mime, "image/tiff" | "image/x-tiff") {
            validate_tiff(reader).await?;
            return Ok("image/tiff".to_owned());
        }
        let mime = mime.to_owned();
        return tokio::task::spawn_blocking(move || {
            validate_raster(reader, &mime)?;
            Ok(mime)
        }).await.map_err(|_| ApiError::internal())?;
    }
    Ok(mime.to_owned())
}

fn unsupported_raster() -> ApiError {
    invalid("Invalid or unsupported raster attachment.")
}

// The installed TIFF decoder receives the staged descriptor alone. Forbid
// nested protocols and require an actual decoded frame, even for an empty file.
async fn validate_tiff(file: File) -> Result<(), ApiError> {
    use std::process::Stdio;
    let status = crate::app::audio::codec_command("/usr/bin/ffmpeg")
        .args([
            "-nostdin",
            "-v",
            "error",
            "-xerror",
            "-abort_on",
            "empty_output",
            "-protocol_whitelist",
            "fd",
            "-f",
            "tiff_pipe",
            "-i",
            "fd:",
            "-map",
            "0:v:0",
            "-frames:v",
            "1",
            "-f",
            "null",
            "-",
        ])
        .stdin(file)
        .stdout(Stdio::null())
        .status()
        .await
        .map_err(|_| ApiError::internal())?;
    if !status.success() {
        return Err(unsupported_raster());
    }
    Ok(())
}

fn validate_raster(file: File, mime: &str) -> Result<(), ApiError> {
    let capacity = crate::core::allocation_capacity() as u64;
    if mime == "image/gif" {
        let mut options = gif::DecodeOptions::new();
        options.set_memory_limit(gif::MemoryLimit::Bytes(
            capacity.try_into().map_err(|_| unsupported_raster())?,
        ));
        let mut reader = options
            .read_info(BufReader::new(file))
            .map_err(|_| unsupported_raster())?;
        reader
            .read_next_frame()
            .map_err(|_| unsupported_raster())?
            .ok_or_else(unsupported_raster)?;
        return Ok(());
    }
    let format = match mime {
        "image/png" => ImageFormat::Png,
        "image/jpeg" => ImageFormat::Jpeg,
        "image/webp" => ImageFormat::WebP,
        "image/bmp" | "image/x-ms-bmp" => ImageFormat::Bmp,
        _ => return Err(unsupported_raster()),
    };
    let mut reader = ImageReader::with_format(BufReader::new(file), format);
    let mut limits = Limits::no_limits();
    limits.max_alloc = Some(capacity);
    reader.limits(limits);
    reader.decode().map_err(|_| unsupported_raster())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::storage::sealed_file;

    #[test]
    fn wide_rasters_still_require_valid_image_data() {
        let mut bytes = Vec::new();
        {
            let encoder = png::Encoder::new(&mut bytes, 16_001, 1);
            let mut writer = encoder.write_header().unwrap();
            writer.write_image_data(&vec![42; 16_001]).unwrap();
        }
        assert!(validate_raster(sealed_file(&bytes).unwrap(), "image/png").is_ok());
        assert!(validate_raster(sealed_file(&bytes[..22]).unwrap(), "image/png").is_err());
    }

    #[tokio::test]
    async fn tiff_requires_a_decodable_frame() {
        let mut image = b"II*\0\x08\0\0\0".to_vec();
        // One 8-bit grey pixel, in a single uncompressed strip following the IFD.
        let fields = [
            (256u16, 4u16, 1u32),
            (257, 4, 1),
            (258, 3, 8),
            (259, 3, 1),
            (262, 3, 1),
            (273, 4, 122),
            (277, 3, 1),
            (278, 4, 1),
            (279, 4, 1),
        ];
        image.extend((fields.len() as u16).to_le_bytes());
        for (tag, kind, value) in fields {
            image.extend(tag.to_le_bytes());
            image.extend(kind.to_le_bytes());
            image.extend(1u32.to_le_bytes());
            image.extend(value.to_le_bytes());
        }
        image.extend(0u32.to_le_bytes());
        image.push(42);
        assert!(validate_tiff(sealed_file(&image).unwrap()).await.is_ok());
        assert!(
            validate_tiff(sealed_file(&image[..10]).unwrap())
                .await
                .is_err()
        );
    }
}
