//! Stream private uploads without holding a journal or session lock while
//! waiting for the client. Check authority and shared capacity again on commit.

use super::*;
use crate::core::{
    http::file_response::source_code,
    storage::{DiskError, DiskIdentity, StagedFile, configured_file_root, display_name, file_key},
};
use axum::{extract::Multipart, http::StatusCode};

type Error = DraftHttpError;
mod shared_quota;

fn rejection(status: StatusCode, detail: impl Into<String>) -> Error {
    Error::Api(ApiError::new(status, detail))
}

fn full() -> Error {
    rejection(
        StatusCode::INSUFFICIENT_STORAGE,
        "Chat attachment storage is full.",
    )
}

fn too_large(limit: u64) -> Error {
    rejection(
        StatusCode::PAYLOAD_TOO_LARGE,
        format!("The attachment exceeds the {limit}-byte limit."),
    )
}

fn disk_error(error: DiskError) -> Error {
    match error {
        DiskError::Database(error) => error.into(),
        DiskError::Io(error) if error.raw_os_error() == Some(libc::ENOSPC) => full(),
        _ => Rejection::Unavailable.into(),
    }
}

fn multipart(error: axum::extract::multipart::MultipartError) -> Error {
    rejection(error.status(), "Invalid Chat attachment upload.")
}

fn media(name: &str, declared: &str, bytes: &[u8]) -> Result<String, Error> {
    let declared = declared
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    let extension = name
        .rsplit_once('.')
        .map(|(_, value)| value.to_ascii_lowercase())
        .unwrap_or_default();
    let guessed = mime_guess::from_path(name).first_raw();
    if matches!(
        declared.as_str(),
        "image/svg+xml" | "application/x-msdownload"
    ) || matches!(guessed, Some("image/svg+xml" | "application/x-msdownload"))
        || matches!(extension.as_str(), "svg" | "svgz" | "exe" | "dll")
        || declared.len() > 255
        || declared.chars().any(char::is_control)
    {
        return Err(rejection(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "This active or executable file type is not accepted.",
        ));
    }
    let prefix = bytes.trim_ascii_start().to_ascii_lowercase();
    if source_code(name, "") {
        return Ok(guessed.filter(|mime| {
            !mime.starts_with("image/") && !mime.starts_with("audio/") && !mime.starts_with("video/")
        }).unwrap_or("text/plain").into());
    }
    if source_code("", &declared) {
        return Ok(declared);
    }
    if prefix.starts_with(b"#!") {
        return Ok("text/plain".into());
    }
    if prefix.starts_with(b"<svg")
        || (prefix.starts_with(b"<?xml") && prefix.windows(4).any(|s| s == b"<svg"))
        || (!matches!(declared.as_str(), "text/html" | "application/xhtml+xml")
            && !matches!(extension.as_str(), "html" | "htm" | "xhtml")
            && (prefix.starts_with(b"<!doctype html")
                || prefix.starts_with(b"<html")
                || prefix.starts_with(b"<script")))
    {
        return Err(rejection(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "This active or executable file content is not accepted.",
        ));
    }
    if declared.is_empty() || declared == "application/octet-stream" {
        return Ok(match extension.as_str() {
            "png" => "image/png",
            "jpg" | "jpeg" => "image/jpeg",
            "gif" => "image/gif",
            "webp" => "image/webp",
            "pdf" => "application/pdf",
            "txt" => "text/plain",
            "csv" => "text/csv",
            "html" | "htm" => "text/html",
            "mp3" => "audio/mpeg",
            "mp4" => "video/mp4",
            "wav" => "audio/wav",
            "zip" => "application/zip",
            _ => guessed.unwrap_or("application/octet-stream"),
        }
        .into());
    }
    // Older clients use alternate labels for PNG and JPEG. Keep the original
    // bytes and use the same canonical MIME for private and direct uploads.
    let expected = match declared.as_str() {
        "image/jpg" | "image/pjpeg" => image::ImageFormat::Jpeg,
        "image/x-png" => image::ImageFormat::Png,
        _ => return Ok(declared),
    };
    if image::guess_format(bytes).ok() != Some(expected) {
        return Err(rejection(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "The attachment does not match its declared image type.",
        ));
    }
    Ok(expected.to_mime_type().to_owned())
}

async fn capacity(db: &mut Tx<'_>) -> Result<(u64, u64), Error> {
    Ok(crate::app::messenger::native_resources::files::capacity(db).await?)
}

// Include uncommitted stages in this server's quota. The publication lock
// below also serializes the final accounting between server instances.
static STAGED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[derive(Default)]
struct Reservation {
    bytes: u64,
    publication_lock: Option<std::fs::File>,
}

impl Reservation {
    fn extend(&mut self, bytes: u64, available: u64) -> Result<(), Error> {
        use std::sync::atomic::Ordering::SeqCst;
        STAGED
            .fetch_update(SeqCst, SeqCst, |used| {
                used.checked_add(bytes).filter(|n| *n <= available)
            })
            .map_err(|_| full())?;
        self.bytes += bytes;
        Ok(())
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        STAGED.fetch_sub(self.bytes, std::sync::atomic::Ordering::SeqCst);
    }
}

pub(super) async fn receive(
    State(state): State<AppState>,
    actor: Actor,
    Path((room, key)): Path<(Uuid, Uuid)>,
    axum::Extension(chat_root): axum::Extension<Option<std::path::PathBuf>>,
    headers: HeaderMap,
    mut input: Multipart,
) -> Result<Json<File>, Error> {
    let root = configured_file_root().ok_or(Rejection::Unavailable)?;
    let mut db = authorize_draft(&state, &actor, room, &headers).await?;
    let scope = Scope::for_actor(&actor, room);
    lock_draft(&mut db, scope).await?;
    if let Some(item) = files::lookup(&mut db, scope, key).await? {
        db.commit().await?;
        return Ok(Json(item));
    }
    let disk = DiskIdentity::select(&mut db, &root)
        .await
        .map_err(disk_error)?;
    let (limit, available) = capacity(&mut db).await?;
    db.commit().await?;

    let field = input
        .next_field()
        .await
        .map_err(multipart)?
        .filter(|field| field.name() == Some("file"))
        .ok_or(Rejection::Invalid("Missing attachment."))?;
    let mut incoming = Incoming::read(field, disk, key, (limit, available)).await?;
    if input.next_field().await.map_err(multipart)?.is_some() {
        return Err(Rejection::Invalid("A single attachment is required.").into());
    }

    let mut db = authorize_draft(&state, &actor, room, &headers).await?;
    lock_draft(&mut db, scope).await?;
    // Serialize the per-session count and key claim with Python draft uploads.
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1))")
        .bind(format!("draft-files:{}:{room}", scope.user))
        .execute(&mut *db)
        .await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('chat.upload.capacity',0))")
        .execute(&mut *db)
        .await?;
    if let Some(item) = files::lookup(&mut db, scope, key).await? {
        db.commit().await?;
        return Ok(Json(item));
    }
    let occupied = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT FROM public.chat_draft_files WHERE id=$1)",
    )
    .bind(key)
    .fetch_one(&mut *db)
    .await?;
    if occupied {
        return Err(Rejection::Denied.into());
    }
    let count = sqlx::query_scalar::<_,i64>("SELECT count(*) FROM public.chat_draft_files WHERE user_id=$1 AND room_id=$2 AND session_key=$3")
        .bind(scope.user).bind(room).bind(scope.family).fetch_one(&mut *db).await?;
    if count >= 20 {
        return Err(Rejection::Invalid("A draft accepts at most 20 attachments").into());
    }
    let (id, disk) = incoming
        .register_inner(&mut db, Some(scope.user), 0)
        .await?;
    sqlx::query("INSERT INTO public.file_aliases(id,file_id,uri) VALUES(gen_random_uuid(),$1,$2)")
        .bind(id)
        .bind(alias(scope, key))
        .execute(&mut *db)
        .await?;
    sqlx::query("INSERT INTO public.chat_draft_files(id,user_id,room_id,session_key,file_id) VALUES($1,$2,$3,$4,$5)")
        .bind(key).bind(scope.user).bind(room).bind(scope.family).bind(id).execute(&mut *db).await?;
    let item = incoming.item.clone();
    if let Some(chat_root) = chat_root {
        incoming.reserved.publication_lock =
            Some(shared_quota::acquire(&mut db, chat_root, root, item.size).await?);
    }
    Incoming::commit_batch(db, vec![(incoming, id, disk)]).await?;
    Ok(Json(item))
}

pub(in crate::app::chat::message_router) struct Incoming {
    item: File,
    staged: StagedFile,
    reserved: Reservation,
}

impl Incoming {
    async fn read(
        mut field: axum::extract::multipart::Field<'_>,
        disk: DiskIdentity,
        key: Uuid,
        (limit, available): (u64, u64),
    ) -> Result<Self, Error> {
        let name = display_name(field.file_name().unwrap_or(&key.to_string()))
            .ok_or(Rejection::Invalid("Invalid attachment name."))?;
        let mime = field
            .content_type()
            .unwrap_or("application/octet-stream")
            .to_owned();
        let mut staged = disk.stage(limit).await.map_err(disk_error)?;
        let mut reserved = Reservation::default();
        let mut prefix = Vec::new();
        while let Some(chunk) = field.chunk().await.map_err(multipart)? {
            if staged.size() + chunk.len() as u64 > limit {
                return Err(too_large(limit));
            }
            reserved.extend(chunk.len() as u64, available)?;
            prefix.extend_from_slice(&chunk[..chunk.len().min(8192 - prefix.len())]);
            staged.write(&chunk).await.map_err(disk_error)?;
        }
        let item = File {
            key,
            name: name.clone(),
            size: staged.size(),
            mime: media(&name, &mime, &prefix)?,
            uploaded: true,
        };

        Ok(Self {
            item,
            staged,
            reserved,
        })
    }

    pub(in crate::app::chat::message_router) fn signature(&self) -> serde_json::Value {
        serde_json::json!({"sha256":self.staged.sha256(),"name":self.item.name,"mime":self.item.mime,"size":self.item.size})
    }

    pub(in crate::app::chat::message_router) async fn register(
        &self,
        db: &mut Tx<'_>,
        total: &mut u64,
    ) -> Result<(Uuid, DiskIdentity), Rejection> {
        let registration = self
            .register_inner(db, None, *total)
            .await
            .map_err(Rejection::from)?;
        *total += self.item.size;
        Ok(registration)
    }

    async fn register_inner(
        &self,
        db: &mut Tx<'_>,
        created_by: Option<i32>,
        pending: u64,
    ) -> Result<(Uuid, DiskIdentity), Error> {
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('chat.upload.capacity',0))")
            .execute(&mut **db)
            .await?;
        let root = configured_file_root().ok_or(Rejection::Unavailable)?;
        let item = &self.item;
        let (limit, available) = capacity(db).await?;
        if item.size > limit {
            return Err(too_large(limit));
        }
        if item.size > available.saturating_sub(pending) {
            return Err(full());
        }
        let id = Uuid::new_v4();
        let disk = DiskIdentity::select(db, &root).await.map_err(disk_error)?;
        sqlx::query(
        "INSERT INTO public.files(id,name,original_name,media_type,size_bytes,sha256,backend,storage_key,created_by)
         VALUES($1,$2,$2,$3,$4,$5,'disk',$6,$7)",
    ).bind(id).bind(&item.name).bind(&item.mime).bind(item.size as i64).bind(self.staged.sha256()).bind(file_key(id))
        .bind(created_by)
        .execute(&mut **db).await?;

        Ok((id, disk))
    }

    pub(in crate::app::chat::message_router) async fn commit_batch(
        db: Tx<'static>,
        batch: Vec<(Self, Uuid, DiskIdentity)>,
    ) -> Result<(), Rejection> {
        // Disconnects during publication must not abandon the registration.
        tokio::spawn(async move {
            let mut reservations = Vec::new();
            let mut uploads = Vec::new();
            for (file, id, disk) in batch {
                reservations.push(file.reserved);
                uploads.push((file.staged, disk, id));
            }
            StagedFile::commit_uploads(db, uploads, disk_error).await
        })
        .await
        .map_err(|_| Rejection::Unavailable)?
        .map_err(Rejection::from)
    }
}

impl From<DraftHttpError> for Rejection {
    fn from(error: DraftHttpError) -> Self {
        match error {
            DraftHttpError::Api(error) => Self::Upload(error),
            DraftHttpError::Domain(error) => error,
        }
    }
}

// The composer sends files before its client ID and can fall back to this
// endpoint when an upload key has expired. Never create a hidden private draft.
pub(super) async fn direct(
    State(state): State<AppState>,
    actor: Actor,
    Path(room): Path<Uuid>,
    headers: HeaderMap,
    mut input: Multipart,
) -> Result<Response, Error> {
    use serde_json::{Map, Value};
    let mut db = authorize_draft(&state, &actor, room, &headers).await?;
    let root = configured_file_root().ok_or(Rejection::Unavailable)?;
    let limits = capacity(&mut db).await?;
    db.commit().await?;
    let mut incoming = Vec::new();
    let mut keys = Vec::new();
    let mut values = Map::new();
    let mut remaining = 1_200_000;
    while let Some(mut field) = input.next_field().await.map_err(multipart)? {
        let name = field.name().unwrap_or_default().to_owned();
        if name == "files" {
            if incoming.len() + keys.len() >= 20 {
                return Err(Rejection::Invalid("A message accepts at most 20 attachments.").into());
            }
            let disk = {
                let mut db = state.pool.acquire().await?;
                DiskIdentity::select(&mut db, &root)
                    .await
                    .map_err(disk_error)?
            };
            incoming.push(Incoming::read(field, disk, Uuid::new_v4(), limits).await?);
            continue;
        }
        if name.len() > 64 || values.len() >= 24 || field.file_name().is_some() {
            return Err(Rejection::Invalid("Invalid attachment fields.").into());
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = field.chunk().await.map_err(multipart)? {
            if chunk.len() > remaining {
                return Err(too_large(1_200_000));
            }
            remaining -= chunk.len();
            bytes.extend_from_slice(&chunk);
        }
        let text =
            String::from_utf8(bytes).map_err(|_| Rejection::Invalid("Invalid attachment text."))?;
        let (target, value) = match name.as_str() {
            "draft_file_keys" => {
                if incoming.len() + keys.len() >= 20 {
                    return Err(
                        Rejection::Invalid("A message accepts at most 20 attachments.").into(),
                    );
                }
                keys.push(
                    Uuid::parse_str(&text)
                        .map_err(|_| Rejection::Invalid("Invalid attachment key."))?,
                );
                continue;
            }
            "resource_uris" => (
                "resource_uris",
                serde_json::from_str(&text)
                    .map_err(|_| Rejection::Invalid("Invalid resources."))?,
            ),
            "composer_text" => (
                "text",
                Value::String(
                    serde_json::from_str::<String>(&text)
                        .map_err(|_| Rejection::Invalid("Invalid composer text."))?,
                ),
            ),
            "expected_deep" | "work_requested" | "draft_revision" | "document_editor"
            | "project_task_id" => (
                name.as_str(),
                serde_json::from_str(&text)
                    .map_err(|_| Rejection::Invalid("Invalid attachment field."))?,
            ),
            _ => (name.as_str(), Value::String(text)),
        };
        if values.insert(target.to_owned(), value).is_some() {
            return Err(Rejection::Invalid("Duplicate attachment field.").into());
        }
    }
    let mut body: MessageCreate = serde_json::from_value(Value::Object(values))
        .map_err(|_| Rejection::Invalid("Invalid attachment fields."))?;
    body.draft_file_keys = Some(keys);
    if incoming.is_empty() {
        return Err(Rejection::Invalid("Missing attachment.").into());
    }
    let receipt = super::super::submit(
        &state,
        &actor,
        room,
        &body,
        crate::app::chat::desktop_screen::identity(&actor, &headers),
        incoming,
    )
    .await?;
    Ok((StatusCode::CREATED, Json(receipt)).into_response())
}

#[test]
fn chat_image_aliases_require_matching_bytes() {
    let jpeg = b"\xff\xd8\xff\xe0";
    let png = b"\x89PNG\r\n\x1a\n";
    for (alias, bytes, canonical) in [
        ("IMAGE/JPG; name=portrait", jpeg.as_slice(), "image/jpeg"),
        ("image/pjpeg", jpeg.as_slice(), "image/jpeg"),
        ("image/x-png", png.as_slice(), "image/png"),
    ] {
        assert_eq!(
            media("picture", alias, bytes).ok().as_deref(),
            Some(canonical)
        );
        assert!(media("picture.svg", alias, bytes).is_err());
        assert!(media("picture", alias, b"GIF89a").is_err());
    }
    assert!(media("picture.png", "image/x-png", jpeg).is_err());
    assert!(media("picture.jpg", "image/jpg", png).is_err());
}
