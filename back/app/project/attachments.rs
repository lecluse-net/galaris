//! Task-owned uploads use the same immutable store as Document attachments.
//! A URI supplied by a caller is only a link. Only server-created attachment
//! rows share their primary key with the file they own.
use super::*;
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Multipart, Path, State},
    http::{HeaderMap, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use crate::core::{
    storage::{self, DiskIdentity, FileRegistration, StagedFile, display_name},
    user::Actor,
};

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/project/attachments/{file}", get(resolve))
        .route("/api/project/{task}/attachments/{file}", get(download))
        .route("/api/project/{task}/attachments/{file}/insights", get(insights))
        .route("/api/project/{task}/uploads/{action}", post(upload).layer(DefaultBodyLimit::disable()))
}

fn unavailable() -> ApiError {
    ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "Task file storage unavailable")
}

fn caller(actor: &Actor) -> Caller {
    Caller { user: Some(actor.user.id), role: actor.role_id, ..Default::default() }
}

async fn check(db: &mut Tx<'_>, actor: &Actor, task: i32, action: &str) -> Result<()> {
    let mut a = caller(actor);
    a.authorize(db, action, action != "get").await?;
    let access = read::access(db, &a, task).await?.ok_or_else(missing)?;
    if action == "attach" && !access.editable { return Err(denied()); }
    Ok(())
}

pub(super) struct Upload {
    name: String,
    media: String,
    staged: StagedFile,
    destination: Option<(DiskIdentity, Uuid)>,
}

impl Upload {
    pub(super) fn signature(&self) -> Value {
        json!([self.name, self.media, self.staged.sha256()])
    }
}

async fn upload(
    State(state): State<AppState>, actor: Actor, headers: HeaderMap,
    context: events::Context,
    Path((task, action)): Path<(i32, String)>, mut form: Multipart,
) -> Result<Json<Value>> {
    if !matches!(action.as_str(), "attach" | "comment") { return Err(invalid()); }
    if action == "comment" && headers.get("x-editorial-profile-version").and_then(|v| v.to_str().ok()) != Some("1") {
        return Err(conflict());
    }
    let root = storage::configured_file_root().ok_or_else(unavailable)?;
    let mut db = state.pool.begin().await?;
    check(&mut db, &actor, task, &action).await?;
    let (disk, raw_limit) = DiskIdentity::select_with_limit(&mut db, &root)
        .await.map_err(|_| unavailable())?;
    let limit = storage::parse_resource_limit(raw_limit) as u64;
    db.commit().await?;
    let mut command = form.next_field().await.map_err(|_| invalid())?
        .filter(|f| f.name() == Some("command")).ok_or_else(invalid)?;
    let mut data = Vec::new();
    while let Some(chunk) = command.chunk().await.map_err(|_| invalid())? {
        if data.len() + chunk.len() > 2_097_152 { return Err(invalid()); }
        data.extend_from_slice(&chunk);
    }
    drop(command);
    let payload: Value = serde_json::from_slice(&data).map_err(|_| invalid())?;
    if payload["id"] != task { return Err(invalid()); }
    let mut files = Vec::new();
    let mut remaining = limit;
    while let Some(mut field) = form.next_field().await.map_err(|_| invalid())? {
        if field.name() != Some("file") || files.len() >= 20 { return Err(invalid()); }
        let name = field.file_name().and_then(display_name).ok_or_else(invalid)?;
        let media = field.content_type().unwrap_or("application/octet-stream").to_owned();
        if media.len() > 255 { return Err(invalid()); }
        let mut staged = disk.stage(limit).await.map_err(|_| unavailable())?;
        while let Some(chunk) = field.chunk().await.map_err(|_| invalid())? {
            remaining = remaining.checked_sub(chunk.len() as u64)
                .ok_or_else(|| ApiError::new(StatusCode::PAYLOAD_TOO_LARGE, "Attachment limit exceeded"))?;
            staged.write(&chunk).await.map_err(|_| unavailable())?;
        }
        files.push(Upload { name, media, staged, destination: None });
    }
    if files.is_empty() { return Err(invalid()); }
    let mut db = state.pool.begin().await?;
    let mut batch = events::Batch::new(context);
    let response = run_with_files(&mut db, state.encryption.as_deref(), caller(&actor), &action, payload, &mut files, &mut batch).await?;
    batch.commit_with(db, move |tx| {
        // A replay returns the original receipt without registering new bytes.
        let uploads = files.into_iter().filter_map(|file| {
            file.destination.map(|(disk, id)| (file.staged, disk, id))
        });
        StagedFile::commit_uploads(tx, uploads, |_| unavailable())
    }).await?;
    Ok(Json(response))
}

pub(super) async fn register(db: &mut Tx<'_>, a: &Caller, task: i32, comment: Option<Uuid>, files: &mut [Upload], batch: &mut events::Batch) -> Result<()> {
    if files.is_empty() { return Ok(()); }
    let root = storage::configured_file_root().ok_or_else(unavailable)?;
    // Revalidate after the upload, once for this transaction's whole batch.
    let (disk, raw_limit) = DiskIdentity::select_with_limit(db, &root)
        .await.map_err(|_| unavailable())?;
    let limit = storage::parse_resource_limit(raw_limit) as u64;
    if files.iter().map(|f| f.staged.size()).sum::<u64>() > limit { return Err(invalid()); }
    let hashes: Vec<_> = files.iter().map(|file| file.staged.sha256()).collect();
    let manifests: Vec<_> = files.iter().zip(&hashes).map(|(file, hash)| {
        let id = Uuid::new_v4();
        let entry = FileRegistration {
            id,
            name: &file.name,
            media_type: &file.media,
            size_bytes: file.staged.size(),
            sha256: hash,
            created_by: a.user,
        };
        (entry, format!("file://{id}"))
    }).collect();
    FileRegistration::register_many(db, &manifests).await?;
    let ids: Vec<_> = manifests.iter().map(|(file, _)| file.id).collect();
    let uris: Vec<_> = manifests.iter().map(|(_, uri)| uri.as_str()).collect();
    insert(db, a, task, comment, &ids, &uris).await?;
    for (file, id) in files.iter_mut().zip(ids) {
        file.destination = Some((disk.clone(), id));
        batch.record(events::FILE_CREATED, "project", id, Some(id), a.user);
        batch.fact(Fact::ProjectTaskAttachmentAdded, id);
        batch.record(events::ATTACHED, "project", id, Some(id), a.user);
    }
    Ok(())
}

async fn insert(
    db: &mut Tx<'_>,
    a: &Caller,
    task: i32,
    comment: Option<Uuid>,
    ids: &[Uuid],
    uris: &[&str],
) -> Result<()> {
    sqlx::query(
        "INSERT INTO project_task_attachments(id,task_id,comment_id,resource_uri,created_by)
         SELECT id,$2,$3,uri,$4 FROM unnest($1::uuid[],$5::text[]) AS links(id,uri)",
    )
    .bind(ids)
    .bind(task)
    .bind(comment)
    .bind(a.user)
    .bind(uris)
    .execute(&mut **db)
    .await?;
    Ok(())
}

/// Links keep the supplied locator. Service authorization is checked again
/// when opening it. Local files also require the right to create a new alias.
pub(super) async fn link(
    db: &mut Tx<'_>,
    a: &Caller,
    task: i32,
    comment: Option<Uuid>,
    uris: &[&str],
    batch: &mut events::Batch,
) -> Result<()> {
    if uris.is_empty() {
        return Ok(());
    }
    let mut ids = Vec::with_capacity(uris.len());
    let mut providers = Vec::new();
    let mut files = Vec::new();
    let mut aliases = Vec::new();
    for &uri in uris {
        let (scheme, locator) = uri.split_once("://").ok_or_else(invalid)?;
        if uri.len() > 4096
            || uri.chars().any(char::is_control)
            || locator.trim_matches('/').is_empty()
            || scheme.is_empty()
            || scheme.bytes().any(|b| b.is_ascii_uppercase())
            || matches!(scheme, "javascript" | "vbscript" | "blob" | "http")
        {
            return Err(invalid());
        }
        let link = Uuid::new_v4();
        match scheme {
            "file" => {
                let file = crate::app::file_share::managed::file_id(uri).ok_or_else(invalid)?;
                files.push(file);
                aliases.push(format!("task-attachment://{link}"));
            }
            "document" | "data" | "memory" => {
                let first = locator.split('/').next().ok_or_else(invalid)?;
                Uuid::parse_str(first).map_err(|_| invalid())?;
            }
            "https" => {
                let parsed = url::Url::parse(uri).map_err(|_| invalid())?;
                if parsed.host().is_none() || !parsed.username().is_empty() || parsed.password().is_some() {
                    return Err(invalid());
                }
            }
            "galaris" | "console" | "image" => {}
            _ => providers.push(scheme),
        }
        ids.push(link);
    }
    let available = crate::app::services::management_read::resource_providers(db, &providers).await?;
    if providers.iter().any(|code| !available.contains(*code)) {
        return Err(invalid());
    }
    if !crate::app::file_share::can_reshare_all(db, &files, a.user, a.role, a.agent).await? {
        return Err(denied());
    }
    storage::add_aliases(db, &files, &aliases).await?;
    insert(db, a, task, comment, &ids, uris).await?;
    for link in ids {
        batch.fact(Fact::ProjectTaskAttachmentAdded, link);
        batch.record(events::ATTACHED, "project", link, Some(link), a.user);
    }
    Ok(())
}

async fn owned(db: &mut Tx<'_>, task: i32, file: Uuid) -> Result<()> {
    let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT FROM project_task_attachments
        WHERE task_id=$1 AND id=$2 AND resource_uri=$3 AND deleted_at IS NULL)")
        .bind(task).bind(file).bind(format!("file://{file}")).fetch_one(&mut **db).await?;
    if !exists { return Err(missing()); }
    Ok(())
}

// A caller may also be pasting a URI owned by a different provider. Never
// distinguish inaccessible task files from files outside the task domain.
async fn resolve(State(state): State<AppState>, actor: Actor, Path(file): Path<Uuid>) -> Result<Json<Value>> {
    let mut db = state.pool.begin().await?;
    let source = read::attachment_source(&mut db, caller(&actor), file).await?;
    db.commit().await?;
    Ok(Json(source.unwrap_or(Value::Null)))
}

async fn authorize_attachment(state: &AppState, actor: &Actor, task: i32, file: Uuid) -> Result<Tx<'static>> {
    let mut db = state.pool.begin().await?;
    check(&mut db, actor, task, "get").await?;
    if !crate::app::file_share::lock_task_access(&mut db, task, file, actor.user.id).await? {
        return Err(missing());
    }
    Ok(db)
}

async fn insights(State(state): State<AppState>, actor: Actor, Path((task, file)): Path<(i32, Uuid)>) -> Result<Response> {
    let mut db = authorize_attachment(&state, &actor, task, file).await?;
    let value = crate::app::file_share::pdf_insights::for_attachment(&mut db, file).await?;
    db.commit().await?;
    Ok(([(header::CACHE_CONTROL, "private, no-store")], Json(value)).into_response())
}

async fn download(State(state): State<AppState>, actor: Actor, Path((task, file)): Path<(i32, Uuid)>) -> Result<Response> {
    let mut db = authorize_attachment(&state, &actor, task, file).await?;
    let root = storage::configured_file_root().ok_or_else(unavailable)?;
    let bytes = storage::read_immutable_file(&mut db, &root, file).await.map_err(|_| unavailable())?;
    db.commit().await?;
    Ok(([(header::CONTENT_TYPE, "application/octet-stream"), (header::CONTENT_DISPOSITION, "attachment"),
        (header::CACHE_CONTROL, "private, no-store"), (header::X_CONTENT_TYPE_OPTIONS, "nosniff")], bytes).into_response())
}

pub(super) async fn change(
    db: &mut Tx<'_>, a: &Caller, task: i32, action: &str, payload: &Value,
    event: Uuid, batch: &mut events::Batch,
) -> Result<bool> {
    let file: Uuid = required(&payload["attachment_id"])?;
    // Retire only the retention alias created for this validated attachment.
    if action == "detach" && sqlx::query("UPDATE project_task_attachments SET deleted_at=now(),deleted_by=$3
        WHERE task_id=$1 AND id=$2 AND deleted_at IS NULL AND resource_uri <> 'file://'||id")
        .bind(task).bind(file).bind(a.user).execute(&mut **db).await?.rows_affected() == 1
    {
        let alias = format!("task-attachment://{file}");
        if storage::has_alias(db, &alias).await? {
            retire(db, &alias, a.user, event, batch).await?;
        }
        return Ok(true);
    }
    owned(db, task, file).await?;
    if action == "rename_attachment" {
        let name = payload["name"].as_str().and_then(display_name).ok_or_else(invalid)?;
        return Ok(storage::rename_file(db, file, &name, None).await?);
    } else {
        sqlx::query("UPDATE project_task_attachments SET deleted_at=now(),deleted_by=$2 WHERE id=$1")
            .bind(file).bind(a.user).execute(&mut **db).await?;
        retire(db, &format!("file://{file}"), a.user, event, batch).await?;
    }
    Ok(true)
}

async fn retire(
    db: &mut Tx<'_>, alias: &str, user: Option<i32>, event: Uuid, batch: &mut events::Batch,
) -> Result<()> {
    let root = storage::configured_file_root().ok_or_else(unavailable)?;
    let retired = storage::retire_file_reference(db, &root, alias, user).await.map_err(|_| unavailable())?;
    for file in retired {
        batch.record(events::FILE_DELETED, "project", event, Some(file), user);
    }
    Ok(())
}
