use std::path::PathBuf;

use axum::{
    Extension, Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::Response,
    routing::get,
};
use serde::Deserialize;
use uuid::Uuid;

use crate::core::{
    http::{
        ApiError, AppState,
        file_response::{self, Disposition, Representation},
        localized,
    },
    storage::configured_file_root,
    user::Actor,
};

use super::{ManagedDownload, access, managed};
use crate::app::dream::events;
use crate::core::storage::{self, DiskError, DiskIdentity, FileLock, display_name, file_key};
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
pub(super) mod thumbnail;

/// Track the lifetime of a materialized preview by its open descriptor.
/// Closing it (including on cancellation) releases all the temporary data.
pub(super) fn scratch_file() -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .mode(0o600)
        .custom_flags(libc::O_TMPFILE)
        .open(std::env::temp_dir())
}
const READ: &[&str] = &["FILE_ACCESS", "FILE_EDIT"];

pub(super) fn routes() -> Router<AppState> {
    routes_with_root(configured_file_root())
}

#[derive(Clone)]
struct StorageRoot(Option<PathBuf>);

fn routes_with_root(root: Option<PathBuf>) -> Router<AppState> {
    Router::new()
        .route("/api/file-share/files/{file_id}/content", get(download))
        .route(
            "/api/file-share/files/{file_id}",
            axum::routing::patch(rename),
        )
        .route(
            "/api/file-share/files/{file_id}/thumbnail",
            get(thumbnail::direct),
        )
        .route("/api/file-share/browser/thumbnail", get(thumbnail::browser))
        .layer(Extension(StorageRoot(root)))
}

#[derive(Deserialize)]
struct AgentQuery {
    agent_id: i32,
}

async fn download(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(file_id): Path<String>,
    Query(query): Query<AgentQuery>,
    Extension(StorageRoot(root)): Extension<StorageRoot>,
) -> Result<Response, ApiError> {
    let id = Uuid::parse_str(&file_id).map_err(|_| invalid())?;
    serve(&state, &actor, &headers, query.agent_id, id, root, false).await
}

async fn serve(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    agent: i32,
    id: Uuid,
    root: Option<PathBuf>,
    preview: bool,
) -> Result<Response, ApiError> {
    let file = resolve(state, actor, headers, agent, id, root).await?;
    present(file, headers, preview).await
}

pub(crate) async fn present(
    file: ManagedDownload,
    headers: &HeaderMap,
    preview: bool,
) -> Result<Response, ApiError> {
    let (media, disposition) =
        super::console_browser::content::presentation(&file.media_type, preview);
    file_response::serve(
        file.file,
        Representation {
            name: &file.name,
            media_type: media,
            size: file.size,
            sha256: &file.sha256,
            disposition: if disposition == "inline" {
                Disposition::Inline
            } else {
                Disposition::Attachment
            },
            content_security_policy: preview.then_some("sandbox; default-src 'none'"),
        },
        headers,
    )
    .await
}

fn unavailable(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::NOT_FOUND,
        localized(
            headers,
            [
                "Managed file unavailable",
                "Fichier géré indisponible",
                "托管文件不可用",
            ],
        ),
    )
}

#[cfg(test)]
#[path = "tests/downloads/mod.rs"]
pub(super) mod tests;

fn invalid() -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        "Invalid managed file request",
    )
}

#[derive(sqlx::FromRow)]
struct Record {
    id: Uuid,
    name: String,
    media_type: String,
    size_bytes: i64,
    storage_key: String,
    sha256: String,
    readable: bool,
    can_rename: bool,
    can_delete: bool,
}
impl Record {
    fn descriptor(&self) -> Result<Value, ApiError> {
        Ok(super::uploads::descriptor(
            self.id,
            &self.name,
            &self.media_type,
            self.size_bytes.try_into().map_err(|_| invalid())?,
            &self.sha256,
            self.can_rename,
            self.can_delete,
        ))
    }
}

enum Projection {
    Metadata,
    Capabilities,
}

async fn records(
    db: &mut sqlx::PgConnection,
    agent: i32,
    ids: Option<&[Uuid]>,
    cursor: Option<Uuid>,
    query: Option<&str>,
    projection: Projection,
) -> Result<Vec<Record>, ApiError> {
    use crate::app::{messenger, process};
    static SQL: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
        include_str!("downloads/accessible.sql")
            .replace("/* chat account */", messenger::agent_chat_account_sql())
            .replace("/* process */", &process::agent_attachment_sql())
    });
    Ok(sqlx::query_as::<_, Record>(SQL.as_str())
        .bind(agent)
        .bind(ids)
        .bind(cursor)
        .bind(query)
        .bind(matches!(projection, Projection::Capabilities))
        .fetch_all(db)
        .await?)
}

/// Resolve the same live domain grants as a download, without opening bytes.
/// A metadata snapshot is never a substitute for authorization at download.
pub(crate) async fn managed_metadata(
    db: &mut sqlx::PgConnection,
    agent: i32,
    ids: &[Uuid],
) -> Result<std::collections::HashMap<Uuid, (String, String, u64)>, ApiError> {
    available_metadata(db, agent, ids, |row, size| (row.name, row.media_type, size)).await
}

async fn available_metadata<T>(
    db: &mut sqlx::PgConnection,
    agent: i32,
    ids: &[Uuid],
    fields: impl Fn(Record, u64) -> T,
) -> Result<std::collections::HashMap<Uuid, T>, ApiError> {
    let mut metadata = std::collections::HashMap::new();
    // The shared browser query is capped at one page plus a continuation row.
    for batch in ids.chunks(500) {
        for row in records(db, agent, Some(batch), None, None, Projection::Metadata).await? {
            if row.readable && row.storage_key == file_key(row.id) {
                let size = row.size_bytes.try_into().map_err(|_| invalid())?;
                metadata.insert(row.id, fields(row, size));
            }
        }
    }
    Ok(metadata)
}

/// A Document attachment grants permission to ask for a descriptor, never
/// to bypass the referenced file's agent-specific visibility check.
pub(super) async fn descriptors(
    db: &mut sqlx::PgConnection,
    agent: i32,
    ids: &[Uuid],
) -> Result<Vec<(Uuid, Value)>, ApiError> {
    let mut result = Vec::new();
    for batch in ids.chunks(500) {
        for row in records(db, agent, Some(batch), None, None, Projection::Capabilities).await? {
            if row.readable {
                result.push((row.id, row.descriptor()?));
            }
        }
    }
    Ok(result)
}

/// Revalidate delivery after the process has prepared its reference list.
/// Keep owner/manifest locks, then re-read all source grants after any wait.
/// Opening one descriptor at a time bounds the number of open files.
pub(crate) async fn verified_manifests(
    db: &mut Transaction<'_, Postgres>,
    root: &std::path::Path,
    agent: i32,
    ids: &[Uuid],
) -> Result<std::collections::HashMap<Uuid, (String, String, u64, String)>, ApiError> {
    let mut ids = ids.to_vec();
    ids.sort_unstable();
    ids.dedup();
    if ids.is_empty() {
        return Ok(Default::default());
    }
    if let &[id] = ids.as_slice() {
        let file = open(db, root, agent, id).await?;
        return Ok(std::collections::HashMap::from([(id, (file.name, file.media_type, file.size, file.sha256))]));
    }
    for batch in ids.chunks(500) {
        if !storage::lock_files(db, batch, FileLock::Share).await? {
            return Err(unavailable(&HeaderMap::new()));
        }
        sqlx::query(
            "SELECT file_id FROM public.file_owners WHERE agent_id=$1 AND file_id=ANY($2)
             ORDER BY file_id FOR SHARE",
        )
        .bind(agent)
        .bind(batch)
        .execute(&mut **db)
        .await?;
    }
    let metadata = available_metadata(db, agent, &ids, |row, size| {
        (row.name, row.media_type, size, row.sha256)
    }).await?;
    if metadata.len() != ids.len() {
        return Err(unavailable(&HeaderMap::new()));
    }
    let disk = DiskIdentity::select(db, root).await.map_err(storage_error)?;
    for id in ids {
        let size = metadata.get(&id).ok_or_else(|| unavailable(&HeaderMap::new()))?.2;
        disk.clone().open_for_stream(id, size).await.map_err(storage_error)?;
    }
    Ok(metadata)
}

async fn record(
    db: &mut Transaction<'_, Postgres>,
    agent: i32,
    id: Uuid,
) -> Result<Record, ApiError> {
    records(db, agent, Some(&[id]), None, None, Projection::Capabilities)
        .await?
        .pop()
        .filter(|v| v.readable)
        .ok_or_else(|| unavailable(&HeaderMap::new()))
}

fn storage_error(err: DiskError) -> ApiError {
    match err {
        DiskError::Database(e) => e.into(),
        _ => unavailable(&HeaderMap::new()),
    }
}

// Serialize with source changes and check the live grants after any lock wait.
async fn locked_record(
    db: &mut Transaction<'_, Postgres>,
    agent: i32,
    id: Uuid,
) -> Result<Record, ApiError> {
    if !storage::lock_files(db, &[id], FileLock::Share).await? {
        return Err(unavailable(&HeaderMap::new()));
    }
    let row = record(db, agent, id).await?;
    if row.storage_key != file_key(id) {
        return Err(unavailable(&HeaderMap::new()));
    }
    Ok(row)
}

/// Reauthorize a sealed observation under the same grants as an open,
/// without reopening the file or producing another observation.
pub(super) async fn authorize_read(
    db: &mut Transaction<'_, Postgres>,
    agent: i32,
    id: Uuid,
) -> Result<(), ApiError> {
    if managed::owned_digest(db, agent, id).await?.is_some() {
        return Ok(());
    }
    locked_record(db, agent, id).await.map(drop)
}

pub(crate) async fn open(
    db: &mut Transaction<'_, Postgres>,
    root: &std::path::Path,
    agent: i32,
    id: Uuid,
) -> Result<ManagedDownload, ApiError> {
    // Independent files retain the shared ownership lock through open.
    match managed::open_owned(db, root, agent, id).await {
        Ok(file) => return Ok(file),
        Err(managed::ManagedError::Unavailable) => {}
        Err(managed::ManagedError::Database(cause)) => return Err(cause.into()),
        Err(managed::ManagedError::Storage(cause)) => return Err(storage_error(cause)),
        Err(managed::ManagedError::Invalid) => return Err(unavailable(&HeaderMap::new())),
    }
    let row = locked_record(db, agent, id).await?;
    let size = row.size_bytes.try_into().map_err(|_| invalid())?;
    let file = DiskIdentity::select(db, root)
        .await
        .map_err(storage_error)?
        .open_for_stream(id, size)
        .await
        .map_err(storage_error)?;
    Ok(ManagedDownload {
        file: tokio::fs::File::from_std(file),
        name: row.name,
        media_type: row.media_type,
        sha256: row.sha256,
        size,
    })
}

pub(super) async fn agent_source(
    db: &mut Transaction<'_, Postgres>,
    agent: i32,
    uri: &str,
    headers: &HeaderMap,
) -> Result<(Uuid, bool), ApiError> {
    let process = uri.starts_with("galaris://processes/runs/");
    let file = if process {
        static PROCESS_FILE: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| format!(
            "SELECT p.file_id FROM public.files f
             CROSS JOIN LATERAL (SELECT $2::text AS uri, f.sha256 AS digest) source
             CROSS JOIN LATERAL ({}) p
             WHERE f.id=p.file_id AND f.id=$3",
            crate::app::process::agent_attachment_sql()
        ));
        sqlx::query_scalar::<_, Uuid>(PROCESS_FILE.as_str())
        .bind(agent)
        .bind(uri)
        .bind(uri.rsplit('/').next().and_then(|id| id.parse::<Uuid>().ok()).ok_or_else(invalid)?)
        .fetch_optional(&mut **db)
        .await?
        .ok_or_else(|| unavailable(headers))?
    } else {
        managed::file_id(uri).ok_or_else(invalid)?
    };
    Ok((file, process))
}

/// A connected request may copy only a file the agent can read and share.
/// Keep the descriptor of the immutable object whose digest is bound to consent.
pub(crate) async fn open_export(
    db: &mut Transaction<'_, Postgres>,
    agent: i32,
    requester: i32,
    uri: &str,
) -> Result<ManagedDownload, crate::app::harness::contracts::InferenceError> {
    use crate::app::harness::contracts::InferenceError::{Forbidden, Storage};
    use sha2::{Digest, Sha256};
    use tokio::io::{AsyncReadExt, AsyncSeekExt};
    if !managed::allowed(db, agent, requester, false).await? {
        return Err(Forbidden);
    }
    let (id, _) = agent_source(db, agent, uri, &HeaderMap::new())
        .await
        .map_err(|_| Forbidden)?;
    if !super::can_reshare(db, id, None, None, Some(agent))
        .await
        .map_err(|_| Storage)?
    {
        return Err(Forbidden);
    }
    let root = configured_file_root().ok_or(Forbidden)?;
    let mut source = open(db, &root, agent, id).await.map_err(|_| Forbidden)?;
    let mut digest = Sha256::new();
    let mut buffer = vec![0; 64 * 1024];
    let mut size = 0u64;
    loop {
        let n = source.file.read(&mut buffer).await.map_err(|_| Storage)?;
        if n == 0 {
            break;
        }
        digest.update(&buffer[..n]);
        size += n as u64;
    }
    if size != source.size || hex::encode(digest.finalize()) != source.sha256 {
        return Err(Storage);
    }
    source.file.rewind().await.map_err(|_| Storage)?;
    Ok(source)
}

/// Read a persisted reference after the caller has authorized the exact agent.
/// A Process attachment also needs its own live parent grant, even when the
/// same bytes have a second alias that would be accessible independently.
pub(super) async fn agent_file(
    mut db: Transaction<'static, Postgres>,
    agent: i32,
    uri: &str,
    preview: Option<bool>,
    headers: &HeaderMap,
) -> Result<Response, ApiError> {
    use axum::response::IntoResponse;
    let (file, process) = agent_source(&mut db, agent, uri, headers).await?;
    if let Some(preview) = preview {
        let root = configured_file_root().ok_or_else(|| unavailable(headers))?;
        let source = open(&mut db, &root, agent, file).await?;
        db.commit().await?;
        return present(source, headers, preview).await;
    }
    let mut item = record(&mut db, agent, file).await?.descriptor()?;
    if process {
        item["uri"] = json!(uri);
        item["capabilities"] = json!(["info", "read", "copy"]);
        item["metadata"] = json!({});
    }
    db.commit().await?;
    Ok(Json(item).into_response())
}

async fn resolve(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    agent: i32,
    id: Uuid,
    root: Option<PathBuf>,
) -> Result<ManagedDownload, ApiError> {
    let mut db = access::for_agent(state, actor, headers, agent, READ).await?;
    let file = open(
        &mut db,
        &root.ok_or_else(|| unavailable(headers))?,
        agent,
        id,
    )
    .await?;
    db.commit().await?;
    Ok(file)
}

#[derive(Deserialize)]
struct Rename {
    name: String,
}

/// A live grant to read a file can originate in another domain. Only the
/// owner or a current editor of the attached Document may change its name.
async fn change_name(
    db: &mut Transaction<'_, Postgres>,
    agent: i32,
    id: Uuid,
    editor: i32,
    name: String,
    batch: &mut events::Batch,
) -> Result<Option<Record>, ApiError> {
    if !storage::lock_files(db, &[id], FileLock::Update).await? {
        return Ok(None);
    }
    let mut row = record(db, agent, id).await?;
    if !row.can_rename {
        return Ok(None);
    }
    if row.name != name && storage::rename_file(db, id, &name, editor).await? {
        batch.record(events::FILE_RENAMED, "file_share", Uuid::new_v4(), Some(id), Some(editor));
        row.name = name;
    }
    Ok(Some(row))
}

async fn rename(
    State(state): State<AppState>,
    context: crate::app::dream::events::Context,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Query(q): Query<AgentQuery>,
    Json(input): Json<Rename>,
) -> Result<Json<Value>, ApiError> {
    let mut db = access::for_agent(&state, &actor, &headers, q.agent_id, &["FILE_EDIT"]).await?;
    let name = display_name(&input.name).ok_or_else(invalid)?;
    let mut batch = events::Batch::new(context);
    let row = change_name(&mut db, q.agent_id, id, actor.user.id, name, &mut batch)
        .await?
        .ok_or_else(|| unavailable(&headers))?;
    let result = row.descriptor()?;
    batch.commit(db).await?;
    Ok(Json(result))
}

pub(super) async fn info(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    agent: i32,
    uri: &str,
    rights: super::console_browser::MetadataAccess,
) -> Result<Json<Value>, ApiError> {
    let mut db = access::for_agent(state, actor, headers, agent, rights.grants()).await?;
    let row = record(&mut db, agent, managed::file_id(uri).ok_or_else(invalid)?).await?;
    db.commit().await?;
    Ok(Json(row.descriptor()?))
}

pub(super) async fn content(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    agent: i32,
    uri: &str,
    preview: bool,
) -> Result<Response, ApiError> {
    serve(
        state,
        actor,
        headers,
        agent,
        managed::file_id(uri).ok_or_else(invalid)?,
        configured_file_root(),
        preview,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn listing(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    agent: i32,
    uri: &str,
    limit: usize,
    cursor: Option<&str>,
    query: Option<&str>,
) -> Result<Json<Value>, ApiError> {
    let mut db = access::for_agent(state, actor, headers, agent, READ).await?;
    let query = query.map(str::trim);
    if uri != "file://"
        || limit == 0
        || query.is_some_and(|s| s.is_empty())
    {
        return Err(invalid());
    }
    let cursor = cursor
        .filter(|s| !s.is_empty())
        .map(Uuid::parse_str)
        .transpose()
        .map_err(|_| invalid())?;
    let rows = records(&mut db, agent, None, cursor, query, Projection::Capabilities).await?;
    db.commit().await?;
    let mut next = if rows.len() > 500 {
        Some(rows[499].id)
    } else {
        None
    };
    let mut entries = Vec::new();
    let mut last = None;
    for r in rows.iter().take(500).filter(|r| r.readable) {
        if entries.len() == limit {
            next = last;
            break;
        }
        entries.push(r.descriptor()?);
        last = Some(r.id);
    }
    Ok(Json(if let Some(q) = query {
        let hits = entries
            .into_iter()
            .map(|r| json!({"resource":r,"excerpt":""}))
            .collect::<Vec<_>>();
        json!({"uri":uri,"query":q,"mode":"name","hits":hits,"next_cursor":next,"truncated":next.is_some(),"indexing_status":"excluded"})
    } else {
        json!({"uri":uri,"entries":entries,"ancestors":[],"next_cursor":next,"truncated":next.is_some(),"indexing_status":"excluded"})
    }))
}

pub(super) async fn remove(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    agent: i32,
    uri: &str,
    recursive: bool,
    context: crate::app::dream::events::Context,
) -> Result<Json<Value>, ApiError> {
    let document = uri.strip_prefix("document://");
    let grants: &[&str] = if document.is_some() {
        &["DOCUMENT_EDIT", "DOCUMENT_ADMIN"]
    } else {
        &["FILE_EDIT"]
    };
    let db = access::for_agent(state, actor, headers, agent, grants).await?;
    if recursive {
        return Err(invalid());
    }
    if let Some(path) = document {
        let (document, file) = path
            .split_once("/attachments/")
            .ok_or_else(|| unavailable(headers))?;
        let id = Uuid::parse_str(document).map_err(|_| invalid())?;
        let file = Uuid::parse_str(file).map_err(|_| invalid())?;
        crate::app::document::detach_for_agent(state, actor, db, agent, id, file).await?;
    } else {
        let id = managed::file_id(uri).ok_or_else(invalid)?;
        let root = configured_file_root().ok_or_else(|| unavailable(headers))?;
        retire(state, db, &root, agent, id, actor.user.id, headers, context).await?;
    }
    Ok(Json(
        json!({"uri":uri,"operation":"delete","state":"deleted","indexing_status":"excluded"}),
    ))
}

async fn retire(
    state: &AppState,
    mut db: Transaction<'_, Postgres>,
    root: &std::path::Path,
    agent: i32,
    id: Uuid,
    user: i32,
    headers: &HeaderMap,
    context: crate::app::dream::events::Context,
) -> Result<(), ApiError> {
    use crate::app::dream::events;
    use crate::core::storage::{PurgeError, purge_retired_file, retire_file_reference};
    let alias = format!("agent-file://{agent}/{id}");
    let deleted = sqlx::query("DELETE FROM public.file_owners WHERE file_id=$1 AND agent_id=$2")
        .bind(id)
        .bind(agent)
        .execute(&mut *db)
        .await?;
    if deleted.rows_affected() != 1 {
        return Err(unavailable(headers));
    }
    let retired = retire_file_reference(&mut db, root, &alias, Some(user))
        .await
        .map_err(|e| match e {
            PurgeError::Database(cause) => ApiError::from(cause),
            _ => unavailable(headers),
        })?;
    // Other live aliases protect both the bytes and their owning domains.
    // Roll back the provisional ownership change and alias removal together.
    if retired != [id] {
        return Err(unavailable(headers));
    }
    crate::app::memory::retire_managed_file(&mut db, id, user)
        .await
        .map_err(|e| match e {
            crate::app::memory::ContactForgetError::Database(cause) => ApiError::from(cause),
            _ => ApiError::new(StatusCode::CONFLICT, "Linked memory could not be retired"),
        })?;
    let mut batch = events::Batch::new(context);
    batch.record(events::FILE_DELETED, "file_share", Uuid::new_v4(), Some(id), Some(user));
    batch.commit(db).await?;
    if purge_retired_file(&state.pool, root, id).await.is_err() {
        tracing::warn!(file_id=%id,"Managed file removal committed, physical cleanup pending");
    }
    Ok(())
}
