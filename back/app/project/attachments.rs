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
    storage::{self, DiskIdentity, StagedFile, display_name, file_key},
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
    let editable: bool = sqlx::query_scalar(concat!(
        include_str!("acl.sql"), " SELECT editable FROM visible WHERE id=$4"
    ))
    .bind(a.user).bind(a.agent).bind(a.admin).bind(task)
    .fetch_optional(&mut **db).await?.ok_or_else(missing)?;
    if action == "attach" && !editable { return Err(denied()); }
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
    let limit = storage::resource_limit(&mut db).await.map_err(|_| unavailable())? as u64;
    let disk = DiskIdentity::select(&mut db, &root).await.map_err(|_| unavailable())?;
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
    let mut first = Some(disk);
    while let Some(mut field) = form.next_field().await.map_err(|_| invalid())? {
        if field.name() != Some("file") || files.len() >= 20 { return Err(invalid()); }
        let name = field.file_name().and_then(display_name).ok_or_else(invalid)?;
        let media = field.content_type().unwrap_or("application/octet-stream").to_owned();
        if media.len() > 255 { return Err(invalid()); }
        let disk = match first.take() {
            Some(disk) => disk,
            None => {
                let mut db = state.pool.acquire().await?;
                DiskIdentity::select(&mut db, &root).await.map_err(|_| unavailable())?
            }
        };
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
    let limit = storage::resource_limit(db).await.map_err(|_| unavailable())? as u64;
    if files.iter().map(|f| f.staged.size()).sum::<u64>() > limit { return Err(invalid()); }
    for file in files {
        let id = Uuid::new_v4();
        let uri = format!("file://{id}");
        let disk = DiskIdentity::select(db, &root).await.map_err(|_| unavailable())?;
        sqlx::query("INSERT INTO files(id,name,original_name,media_type,size_bytes,sha256,backend,storage_key,created_by)
            VALUES($1,$2,$2,$3,$4,$5,'disk',$6,$7)")
            .bind(id).bind(&file.name).bind(&file.media).bind(file.staged.size() as i64)
            .bind(file.staged.sha256()).bind(file_key(id)).bind(a.user).execute(&mut **db).await?;
        sqlx::query("INSERT INTO file_aliases(id,file_id,uri) VALUES(gen_random_uuid(),$1,$2)")
            .bind(id).bind(&uri).execute(&mut **db).await?;
        sqlx::query("INSERT INTO project_task_attachments(id,task_id,comment_id,resource_uri,created_by) VALUES($1,$2,$3,$4,$5)")
            .bind(id).bind(task).bind(comment).bind(uri).bind(a.user).execute(&mut **db).await?;
        file.destination = Some((disk, id));
        batch.record(events::FILE_CREATED, "project", id, Some(id), a.user);
        batch.fact(Fact::ProjectTaskAttachmentAdded, id);
        batch.record(events::ATTACHED, "project", id, Some(id), a.user);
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
    let mut a = caller(&actor);
    a.authorize(&mut db, "get", false).await?;
    let source: Option<Value> = sqlx::query_scalar(concat!(
        include_str!("acl.sql"), include_str!("attachment_sources.sql"),
        " SELECT to_jsonb(s) FROM attachment_sources s WHERE s.id=$4"
    ))
    .bind(a.user).bind(a.agent).bind(a.admin).bind(file)
    .fetch_optional(&mut *db).await?;
    db.commit().await?;
    Ok(Json(source.unwrap_or(Value::Null)))
}

async fn authorize_attachment(state: &AppState, actor: &Actor, task: i32, file: Uuid) -> Result<Tx<'static>> {
    let mut db = state.pool.begin().await?;
    check(&mut db, actor, task, "get").await?;
    let readable: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM task_file_bindings b JOIN file_user_access a USING(file_id)
         WHERE b.task_id=$1 AND b.file_id=$2 AND a.user_id=$3 AND a.via_task FOR SHARE OF a)",
    ).bind(task).bind(file).bind(actor.user.id).fetch_one(&mut *db).await?;
    if !readable { return Err(missing()); }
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
        if sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT FROM file_aliases WHERE uri=$1)")
            .bind(&alias).fetch_one(&mut **db).await?
        {
            retire(db, &alias, a.user, event, batch).await?;
        }
        return Ok(true);
    }
    owned(db, task, file).await?;
    if action == "rename_attachment" {
        let name = payload["name"].as_str().and_then(display_name).ok_or_else(invalid)?;
        return Ok(sqlx::query("UPDATE files SET name=$2 WHERE id=$1 AND deleted_at IS NULL AND name IS DISTINCT FROM $2")
            .bind(file).bind(name).execute(&mut **db).await?.rows_affected() == 1);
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
