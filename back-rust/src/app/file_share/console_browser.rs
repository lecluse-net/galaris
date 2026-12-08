//! The native Console projection of File Share's existing browser API.

use axum::{
    Json, Router,
    extract::{Query, State},
    http::{HeaderMap, StatusCode},
    response::Response,
    routing::get,
};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};

use crate::{
    app::console::{ConsoleFiles, ConsoleReadError, FileEntry, FileError},
    core::{
        authorize,
        http::{ApiError, AppState, localized},
        user::Actor,
    },
};

mod content;
pub(super) mod uri;

const READ: &[&str] = &["FILE_ACCESS", "FILE_EDIT"];
const EDIT: &[&str] = &["FILE_EDIT"];
const GLOBAL: &[&str] = &["AGENT_MANAGE_ALL"];
const CAPABILITIES: &[&str] = &["delete", "info", "list", "move", "rename", "read", "search"];

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/file-share/browser/schemes", get(schemes))
        .route("/api/file-share/browser/entries", get(entries))
        .route("/api/file-share/browser/info", get(info))
        .route("/api/file-share/browser/search", get(search))
        .route("/api/file-share/browser/content", get(download))
        .route(
            "/api/file-share/browser/entry",
            axum::routing::patch(rename).delete(remove),
        )
}

#[derive(Deserialize)]
struct Agent {
    agent_id: i32,
}

#[derive(Deserialize)]
struct Reference {
    agent_id: i32,
    uri: String,
}

#[derive(Deserialize)]
struct Listing {
    agent_id: i32,
    uri: String,
    #[serde(default = "page_size")]
    limit: usize,
    cursor: Option<String>,
}

fn page_size() -> usize {
    50
}

#[derive(Deserialize)]
struct Search {
    agent_id: i32,
    uri: String,
    query: String,
    cursor: Option<String>,
}

#[derive(Deserialize)]
struct Download {
    agent_id: i32,
    uri: String,
    #[serde(default = "preview_default")]
    preview: bool,
}

fn preview_default() -> bool {
    true
}

#[derive(Deserialize)]
struct Rename {
    name: String,
}

#[derive(Deserialize)]
struct Remove {
    agent_id: i32,
    uri: String,
    #[serde(default)]
    recursive: bool,
}

struct Binding {
    id: i32,
    files: ConsoleFiles,
    indexing: String,
}

async fn access<'a>(
    state: &'a AppState,
    actor: &Actor,
    headers: &HeaderMap,
    agent: i32,
    edit: bool,
) -> Result<(Transaction<'a, Postgres>, Option<Binding>), ApiError> {
    let mut tx = state.pool.begin().await?;
    let grants = if edit { EDIT } else { READ };
    if !edit {
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
            .execute(&mut *tx)
            .await?;
    }
    let permitted = if edit {
        authorize::lock_any(&mut tx, actor.user.id, actor.role_id, grants).await?
    } else {
        authorize::check_any_in(&mut *tx, actor, grants).await?
    };
    if !permitted {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            localized(
                headers,
                [
                    "File privilege required",
                    "Privilège Fichiers requis",
                    "需要文件访问权限",
                ],
            ),
        ));
    }
    let global = if edit {
        authorize::lock_any(&mut tx, actor.user.id, actor.role_id, GLOBAL).await?
    } else {
        authorize::check_any_in(&mut *tx, actor, GLOBAL).await?
    };
    let allowed: Option<i32> = sqlx::query_scalar(if edit {
        "SELECT id FROM public.agents WHERE id=$1 AND deleted_at IS NULL AND (user_id=$2 OR $3) FOR SHARE"
    } else {
        "SELECT id FROM public.agents WHERE id=$1 AND deleted_at IS NULL AND (user_id=$2 OR $3)"
    }).bind(agent).bind(actor.user.id).bind(global).fetch_optional(&mut *tx).await?;
    if allowed.is_none() {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            localized(
                headers,
                ["Agent not found", "Agent introuvable", "找不到智能体"],
            ),
        ));
    }
    let selection =
        ConsoleFiles::open_for_agent(&mut tx, agent, state.encryption.as_deref(), edit).await?;
    Ok((
        tx,
        selection.map(|(id, files, indexing)| Binding {
            id,
            files,
            indexing,
        }),
    ))
}

async fn read(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    reference: Reference,
) -> Result<(Binding, String), ApiError> {
    let (tx, binding) = access(state, actor, headers, reference.agent_id, false).await?;
    tx.commit().await?;
    Ok((
        binding.ok_or_else(|| unavailable(headers))?,
        parse(&reference.uri, headers)?,
    ))
}

fn unavailable(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::NOT_FOUND,
        localized(
            headers,
            [
                "Resource unavailable",
                "Ressource indisponible",
                "资源不可用",
            ],
        ),
    )
}

fn invalid(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        localized(
            headers,
            [
                "Unsupported operation or invalid resource reference",
                "Opération non prise en charge ou référence invalide",
                "不支持的操作或无效引用",
            ],
        ),
    )
}

fn parse(input: &str, headers: &HeaderMap) -> Result<String, ApiError> {
    uri::path(input).ok_or_else(|| invalid(headers))
}

fn failure(error: FileError, headers: &HeaderMap) -> ApiError {
    match error {
        FileError::Missing | FileError::Ssh(ConsoleReadError::UnsafePath) => unavailable(headers),
        FileError::WrongKind
        | FileError::InvalidCursor
        | FileError::Ssh(ConsoleReadError::InvalidLocator) => invalid(headers),
        FileError::Exists | FileError::Ssh(ConsoleReadError::Changed) => ApiError::new(
            StatusCode::CONFLICT,
            localized(
                headers,
                [
                    "Resource changed or destination already exists",
                    "Ressource modifiée ou destination déjà existante",
                    "资源已更改或目标已存在",
                ],
            ),
        ),
        FileError::Ssh(ConsoleReadError::TooLarge) => ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            localized(
                headers,
                [
                    "Resource exceeds the size limit",
                    "La ressource dépasse la taille maximale",
                    "资源超过大小限制",
                ],
            ),
        ),
        FileError::Ssh(ConsoleReadError::Busy | ConsoleReadError::Timeout) => ApiError::new(
            StatusCode::GATEWAY_TIMEOUT,
            localized(
                headers,
                [
                    "Console is busy or timed out",
                    "Console occupée ou délai dépassé",
                    "控制台繁忙或超时",
                ],
            ),
        ),
        FileError::Uncertain => ApiError::new(
            StatusCode::BAD_GATEWAY,
            localized(
                headers,
                [
                    "Change not confirmed. Inspect the resource before retrying.",
                    "Modification non confirmée. Vérifiez la ressource avant de réessayer.",
                    "无法确认更改，请检查后再重试。",
                ],
            ),
        ),
        _ => ApiError::new(
            StatusCode::BAD_GATEWAY,
            localized(
                headers,
                [
                    "Resource provider unavailable",
                    "Fournisseur de ressources indisponible",
                    "资源提供方不可用",
                ],
            ),
        ),
    }
}

fn descriptor(entry: FileEntry) -> Value {
    let name = entry
        .path
        .rsplit('/')
        .next()
        .filter(|name| *name != ".")
        .unwrap_or("console");
    json!({
        "uri":uri::resource(&entry.path,entry.is_dir), "name":name, "entry_name":name,
        "is_collection":entry.is_dir, "media_type":if entry.is_dir { "inode/directory" } else { entry.mime_type },
        "modified_at": entry.modified_at, "size":entry.size,
        "checksum": (!entry.sha256.is_empty()).then_some(entry.sha256),
        "indexing_status":"excluded", "metadata":{}, "capabilities":CAPABILITIES,
    })
}

async fn schemes(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Query(query): Query<Agent>,
) -> Result<Json<Vec<Value>>, ApiError> {
    let (tx, binding) = access(&state, &actor, &headers, query.agent_id, false).await?;
    tx.commit().await?;
    Ok(Json(binding.into_iter().map(|binding| json!({
        "scheme":"console", "label":"Local files (SSH console home)", "example":"console://reports/result.pdf",
        "capabilities":CAPABILITIES, "native":true, "root_listable":true, "file_indexing_mode":binding.indexing,
    })).collect()))
}

async fn entries(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Query(query): Query<Listing>,
) -> Result<Json<Value>, ApiError> {
    let (binding, path) = read(
        &state,
        &actor,
        &headers,
        Reference {
            agent_id: query.agent_id,
            uri: query.uri,
        },
    )
    .await?;
    if !(1..=500).contains(&query.limit) {
        return Err(invalid(&headers));
    }
    let listing = binding
        .files
        .file_list(path, false, query.limit, query.cursor)
        .await
        .map_err(|error| failure(error, &headers))?;
    Ok(Json(json!({
        "uri":uri::resource(&listing.path,true), "entries":listing.entries.into_iter().map(descriptor).collect::<Vec<_>>(),
        "next_cursor":listing.next_cursor, "truncated":listing.truncated, "ancestors":[], "indexing_status":"excluded",
    })))
}

async fn info(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Query(reference): Query<Reference>,
) -> Result<Json<Value>, ApiError> {
    let (binding, path) = read(&state, &actor, &headers, reference).await?;
    let entry = binding
        .files
        .file_info(path, false, 0)
        .await
        .map_err(|error| failure(error, &headers))?;
    Ok(Json(descriptor(entry)))
}

async fn search(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Query(query): Query<Search>,
) -> Result<Json<Value>, ApiError> {
    let (binding, path) = read(
        &state,
        &actor,
        &headers,
        Reference {
            agent_id: query.agent_id,
            uri: query.uri,
        },
    )
    .await?;
    let name = query.query.trim();
    if name.is_empty() || name.chars().count() > 500 {
        return Err(invalid(&headers));
    }
    let offset = query
        .cursor
        .as_deref()
        .unwrap_or("0")
        .parse::<usize>()
        .ok()
        .filter(|value| *value <= 500)
        .ok_or_else(|| invalid(&headers))?;
    let page = binding
        .files
        .file_list(path, true, 500, None)
        .await
        .map_err(|error| failure(error, &headers))?;
    let name_lower = name.to_lowercase();
    let mut matches = page
        .entries
        .into_iter()
        .filter(|entry| {
            entry
                .path
                .rsplit('/')
                .next()
                .unwrap_or_default()
                .to_lowercase()
                .contains(&name_lower)
        })
        .skip(offset);
    let hits = (&mut matches)
        .take(50)
        .map(|entry| json!({"resource":descriptor(entry),"excerpt":""}))
        .collect::<Vec<_>>();
    let next = matches
        .next()
        .is_some()
        .then(|| (offset + hits.len()).to_string());
    Ok(Json(json!({
        "uri":uri::resource(&page.path,true), "query":name, "mode":"name", "hits":hits,
        "truncated":next.is_some() || page.truncated, "next_cursor":next, "indexing_status":"excluded",
    })))
}

async fn download(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Query(query): Query<Download>,
) -> Result<Response, ApiError> {
    let agent = query.agent_id;
    let (binding, path) = read(
        &state,
        &actor,
        &headers,
        Reference {
            agent_id: query.agent_id,
            uri: query.uri,
        },
    )
    .await?;
    let entry = binding
        .files
        .file_info(path, false, 0)
        .await
        .map_err(|error| failure(error, &headers))?;
    let (tx, current) = access(&state, &actor, &headers, agent, false).await?;
    tx.commit().await?;
    if current.is_none_or(|value| value.id != binding.id || value.files != binding.files) {
        return Err(unavailable(&headers));
    }
    content::response(binding.files, entry, query.preview, &headers)
}

async fn rename(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Query(reference): Query<Reference>,
    Json(request): Json<Rename>,
) -> Result<Json<Value>, ApiError> {
    let (tx, binding) = access(&state, &actor, &headers, reference.agent_id, true).await?;
    let binding = binding.ok_or_else(|| unavailable(&headers))?;
    let path = parse(&reference.uri, &headers)?;
    let name = uri::rename_name(&request.name).ok_or_else(|| invalid(&headers))?;
    let source = binding
        .files
        .file_info(path, false, 0)
        .await
        .map_err(|error| failure(error, &headers))?;
    if source.path == "." {
        return Err(unavailable(&headers));
    }
    let destination = source
        .path
        .rsplit_once('/')
        .map_or_else(|| name.clone(), |(parent, _)| format!("{parent}/{name}"));
    let moved = binding
        .files
        .file_move(source.path.clone(), destination, false)
        .await
        .map_err(|error| failure(error, &headers))?;
    tx.commit().await?;
    Ok(Json(json!({
        "indexing_status":"excluded", "source_uri":uri::resource(&source.path,source.is_dir),
        "uri":uri::resource(&moved.path,source.is_dir), "size":moved.size, "moved":true,
    })))
}

async fn remove(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Query(query): Query<Remove>,
) -> Result<Json<Value>, ApiError> {
    let (tx, binding) = access(&state, &actor, &headers, query.agent_id, true).await?;
    let binding = binding.ok_or_else(|| unavailable(&headers))?;
    let path = parse(&query.uri, &headers)?;
    let entry = binding
        .files
        .file_info(path, false, 0)
        .await
        .map_err(|error| failure(error, &headers))?;
    if entry.path == "." {
        return Err(unavailable(&headers));
    }
    if entry.is_dir != query.recursive {
        return Err(invalid(&headers));
    }
    let removed = if query.recursive {
        binding.files.resource_delete_collection(entry.path).await
    } else {
        binding.files.file_delete(entry.path).await
    }
    .map_err(|error| failure(error, &headers))?;
    tx.commit().await?;
    Ok(Json(json!({
        "indexing_status":"excluded","uri":uri::resource(&removed.path,false),
        "operation":"delete","state":removed.state,"size":removed.size,
    })))
}
