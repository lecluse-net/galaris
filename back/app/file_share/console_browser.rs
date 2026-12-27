//! File Share browser router and Console provider implementation.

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

mod chat;
pub(super) mod content;
mod documents;
pub(crate) use documents::internal_descriptors;
#[cfg(target_os = "linux")]
pub(crate) use documents::agent_resource;
#[cfg(target_os = "linux")]
mod https;
#[cfg(target_os = "linux")]
pub(crate) use https::youtube_thumbnail;
mod mail;
pub(super) mod native;
pub(super) mod reads;
pub(super) mod uri;

const READ: &[&str] = &["FILE_ACCESS", "FILE_EDIT"];
/// Chosen by the caller in Rust, never by the browser's management query.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum MetadataAccess {
    Browser,
    Attachment,
    DatasetAttachment,
}

impl MetadataAccess {
    pub(super) fn grants(self) -> &'static [&'static str] {
        match self {
            Self::Browser => READ,
            Self::Attachment => &["DOCUMENT_ACCESS", "DOCUMENT_EDIT", "DOCUMENT_ADMIN"],
            Self::DatasetAttachment => crate::app::document::data_lifecycle::EDIT,
        }
    }
}

/// Dataset references use the selected agent's own connections and grants,
/// even if the manager can also access the source personally.
#[cfg(target_os = "linux")]
pub(crate) async fn dataset_attachment(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    agent: i32,
    uri: &str,
) -> Result<Value, ApiError> {
    let query = Download {
        agent_id: agent,
        uri: uri.into(),
        management: false,
        preview: false,
    };
    let Json(item) = tokio::time::timeout(
        std::time::Duration::from_secs(20),
        describe(state, actor, headers, query, MetadataAccess::DatasetAttachment),
    )
    .await
    .map_err(|_| unavailable(headers))??;
    if item["is_collection"] == true {
        return Err(invalid(headers));
    }
    Ok(item)
}

/// The Document caller checks the parent. Each provider separately verifies
/// the selected agent and the source before its metadata can be attached.
pub(crate) async fn internal_attachment(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    agent: i32,
    uri: &str,
) -> Result<Value, ApiError> {
    let query = Download {
        agent_id: agent,
        uri: uri.into(),
        management: true,
        preview: false,
    };
    let Json(item) = tokio::time::timeout(
        std::time::Duration::from_secs(20),
        describe(state, actor, headers, query, MetadataAccess::Attachment),
    )
    .await
    .map_err(|_| unavailable(headers))?
    .map_err(|error| match error.status() {
        StatusCode::FORBIDDEN | StatusCode::BAD_GATEWAY | StatusCode::GATEWAY_TIMEOUT => unavailable(headers),
        _ => error,
    })?;
    if !attachable(&item) {
        return Err(invalid(headers));
    }
    Ok(item)
}

pub(crate) async fn can_attach_in_chat(
    state: &AppState,
    actor: &Actor,
    agent: i32,
    uri: &str,
) -> bool {
    reads::describe(state, actor, agent, uri, false)
        .await
        .is_ok_and(|item| item["uri"] == uri && attachable(&item))
}

fn attachable(item: &Value) -> bool {
    let (Some(uri), Some(caps)) = (item["uri"].as_str(), item["capabilities"].as_array()) else {
        return false;
    };
    let folder = uri.starts_with("document://folders/");
    (folder && caps.iter().any(|c| c == "list"))
        || (item["is_collection"] != true && caps.iter().any(|c| c == "read"))
}

#[test]
fn attachable_resources_require_read_or_document_folder_listing() {
    let mut entry = json!({"uri":"console://examples","capabilities":["info"]});
    assert!(!attachable(&entry));
    entry["capabilities"] = json!(["info", "read", "list"]);
    assert!(attachable(&entry));
    entry["is_collection"] = json!(true);
    assert!(!attachable(&entry));
    entry["uri"] = json!("document://folders/");
    entry["capabilities"] = json!(["list"]);
    assert!(attachable(&entry));
    entry["capabilities"] = json!(["read"]);
    assert!(!attachable(&entry));
}

const EDIT: &[&str] = &["FILE_EDIT"];
const GLOBAL: &[&str] = &["AGENT_MANAGE_ALL"];
const CAPABILITIES: &[&str] = &["delete", "info", "list", "move", "rename", "read", "search"];

pub(crate) fn routes() -> Router<AppState> {
    Router::new().route(
        "/api/file-share/browser/entry",
        axum::routing::patch(rename).delete(remove),
    )
}

pub(super) fn read_routes() -> Router<AppState> {
    Router::new()
        .route("/api/file-share/browser/entries", get(entries))
        .route("/api/file-share/browser/info", get(info))
        .route("/api/file-share/browser/search", get(search))
        .route("/api/file-share/browser/content", get(download))
}

#[derive(Deserialize)]
struct Reference {
    agent_id: i32,
    uri: String,
}

#[derive(Deserialize)]
struct Listing {
    #[serde(default)]
    management: bool,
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
    #[serde(default)]
    management: bool,
    agent_id: i32,
    uri: String,
    query: String,
    cursor: Option<String>,
}

#[derive(Deserialize)]
struct Download {
    #[serde(default)]
    management: bool,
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
    access: MetadataAccess,
    stamp: Option<String>,
    started_at: chrono::DateTime<chrono::Utc>,
    id: i32,
    files: ConsoleFiles,
    indexing: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Read,
    Edit,
    Recheck,
}

async fn access<'a>(
    state: &'a AppState,
    actor: &Actor,
    headers: &HeaderMap,
    agent: i32,
    mode: Mode,
    access: MetadataAccess,
) -> Result<(Transaction<'a, Postgres>, Option<Binding>), ApiError> {
    let edit = mode == Mode::Edit;
    let grants = if edit { EDIT } else { access.grants() };
    let mut tx = if edit {
        state.pool.begin().await?
    } else {
        state.pool.begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY").await?
    };
    let codes = [grants, GLOBAL].concat();
    let approved = if edit {
        authorize::lock_granted_codes_in(&mut tx, actor.user.id, actor.role_id, &codes).await?
    } else {
        authorize::granted_codes_in(&mut *tx, actor, &codes).await?
    };
    if !super::access::any(&approved, grants) {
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
    let global = approved.contains("AGENT_MANAGE_ALL");
    let allowed = if edit {
        crate::app::agent::lock_managed(&mut tx, agent, actor.user.id, global).await?
    } else {
        crate::app::agent::managed(&mut *tx, agent, actor.user.id, global).await?
    };
    if !allowed {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            localized(
                headers,
                ["Agent not found", "Agent introuvable", "找不到智能体"],
            ),
        ));
    }
    let started_at = chrono::Utc::now();
    let selection =
        ConsoleFiles::open_for_agent(&mut tx, agent, state.encryption.as_deref(), edit).await?;
    // On the return path the journal insert itself checks the original
    // stamp. Keep the fresh role, agent and Console account checks above.
    let stamp = if mode != Mode::Recheck
        && let Some((id, _, indexing)) = &selection
        && indexing == "known_uris"
    {
        static STAMP: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
            super::catalogue_binding::targeted_sql()
                + "SELECT binding_stamp FROM live_bindings WHERE connection_id=$2 AND indexing_mode='known_uris'"
        });
        sqlx::query_scalar(&STAMP)
            .bind(agent)
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?
    } else {
        None
    };
    Ok((
        tx,
        selection.map(|(id, files, indexing)| Binding {
            access,
            stamp,
            started_at,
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
    read_with_access(state, actor, headers, reference, MetadataAccess::Browser).await
}

async fn read_with_access(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    reference: Reference,
    rights: MetadataAccess,
) -> Result<(Binding, String), ApiError> {
    let (tx, binding) = access(state, actor, headers, reference.agent_id, Mode::Read, rights).await?;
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

pub(super) fn descriptor(entry: &FileEntry) -> Value {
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
        "checksum": (!entry.sha256.is_empty()).then_some(&entry.sha256),
        "indexing_status":"excluded", "metadata":{}, "capabilities":CAPABILITIES,
    })
}

async fn entries(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Query(query): Query<Listing>,
) -> Result<Json<Value>, ApiError> {
    if !(1..=500).contains(&query.limit) || query.cursor.as_ref().is_some_and(|c| c.len() > 8192) {
        return Err(invalid(&headers));
    }
    reads::domain!(
        &state,
        &actor,
        query,
        entries,
        query.limit,
        query.cursor.as_deref()
    );
    #[cfg(target_os = "linux")]
    if query.uri.starts_with("file://") {
        return super::downloads::listing(
            &state,
            &actor,
            &headers,
            query.agent_id,
            &query.uri,
            query.limit,
            query.cursor.as_deref(),
            None,
        )
        .await;
    }
    if super::browser::connected(&query.uri) {
        return super::browser::entries(
            &state,
            &actor,
            query.agent_id,
            &query.uri,
            query.limit,
            query.cursor.as_deref(),
        )
        .await;
    }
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
    let result = json!({
        "uri":uri::resource(&listing.path,true), "entries":listing.entries.iter().map(descriptor).collect::<Vec<_>>(),
        "next_cursor":listing.next_cursor, "truncated":listing.truncated, "ancestors":[], "indexing_status":"excluded",
    });
    record(&state, &actor, &headers, query.agent_id, &binding, &result).await?;
    Ok(Json(result))
}

async fn info(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Query(reference): Query<Download>,
) -> Result<Json<Value>, ApiError> {
    describe(&state, &actor, &headers, reference, MetadataAccess::Browser).await
}

async fn describe(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    reference: Download,
    rights: MetadataAccess,
) -> Result<Json<Value>, ApiError> {
    reads::domain!(state, actor, reference, info, rights);
    let agent = reference.agent_id;
    let reference = Reference {
        agent_id: agent,
        uri: reference.uri,
    };
    #[cfg(target_os = "linux")]
    if reference.uri.starts_with("file://") {
        return super::downloads::info(state, actor, headers, agent, &reference.uri, rights).await;
    }
    if super::browser::connected(&reference.uri) {
        return super::browser::info(state, actor, agent, &reference.uri, rights).await;
    }
    let (binding, path) = read_with_access(state, actor, headers, reference, rights).await?;
    let entry = binding
        .files
        .file_info(path, false, 0)
        .await
        .map_err(|error| failure(error, headers))?;
    let result = descriptor(&entry);
    record(state, actor, headers, agent, &binding, &result).await?;
    Ok(Json(result))
}

async fn search(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Query(query): Query<Search>,
) -> Result<Json<Value>, ApiError> {
    if query.query.is_empty()
        || query.query.chars().count() > 500
        || query.cursor.as_ref().is_some_and(|c| c.len() > 8192)
    {
        return Err(invalid(&headers));
    }
    reads::domain!(
        &state,
        &actor,
        query,
        search,
        &query.query,
        query.cursor.as_deref()
    );
    #[cfg(target_os = "linux")]
    if query.uri.starts_with("file://") {
        return super::downloads::listing(
            &state,
            &actor,
            &headers,
            query.agent_id,
            &query.uri,
            50,
            query.cursor.as_deref(),
            Some(&query.query),
        )
        .await;
    }
    if super::browser::connected(&query.uri) {
        return super::browser::search(
            &state,
            &actor,
            query.agent_id,
            &query.uri,
            &query.query,
            query.cursor.as_deref(),
        )
        .await;
    }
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
        .map(|entry| json!({"resource":descriptor(&entry),"excerpt":""}))
        .collect::<Vec<_>>();
    let next = matches
        .next()
        .is_some()
        .then(|| (offset + hits.len()).to_string());
    let result = json!({
        "uri":uri::resource(&page.path,true), "query":name, "mode":"name", "hits":hits,
        "truncated":next.is_some() || page.truncated, "next_cursor":next, "indexing_status":"excluded",
    });
    record(&state, &actor, &headers, query.agent_id, &binding, &result).await?;
    Ok(Json(result))
}

/// Read an explicitly selected input. A scheduled agent can use only its
/// own resources. A human selection also has the normal browser dispatch,
/// with the same role, account and capabilities as any interactive read.
#[cfg(target_os = "linux")]
pub(crate) async fn process_descriptor(
    state: &AppState,
    actor: Option<&Actor>,
    agent: i32,
    uri: &str,
) -> Result<Value, ApiError> {
    let headers = HeaderMap::new();
    let info: Value = if let Some(actor) = actor.filter(|_| {
        super::managed::file_id(uri).is_none() && !uri.starts_with("galaris://processes/runs/")
    }) {
        reads::describe(state, actor, agent, uri, true).await?
    } else {
        let response =
            agent_resource(state.pool.begin().await?, agent, uri, None, &headers).await?;
        let data = crate::core::http::read_body(response.into_body()).await?;
        serde_json::from_slice(&data).map_err(|_| invalid(&headers))?
    };
    if !attachable(&info) || info["is_collection"] == true {
        return Err(unavailable(&headers));
    }
    Ok(info)
}

#[cfg(target_os = "linux")]
pub(crate) async fn process_source(
    state: &AppState,
    actor: Option<&Actor>,
    agent: i32,
    uri: &str,
) -> Result<(Value, Response), ApiError> {
    let headers = HeaderMap::new();
    let info = process_descriptor(state, actor, agent, uri).await?;
    let response = if let Some(actor) = actor.filter(|_| {
        super::managed::file_id(uri).is_none() && !uri.starts_with("galaris://processes/runs/")
    }) {
        reads::load(state, actor, agent, uri, true).await?
    } else {
        agent_resource(state.pool.begin().await?, agent, uri, Some(false), &headers).await?
    };
    if response.status() != StatusCode::OK {
        return Err(unavailable(&headers));
    }
    Ok((info, response))
}

/// Read through the same provider and permissions as a selection in the file
/// browser. Never forward the caller's range or cache headers to the provider.
pub(crate) async fn import_resource(
    state: &AppState,
    actor: &Actor,
    agent: i32,
    uri: &str,
    limit: usize,
) -> Result<(String, String, Vec<u8>), ApiError> {
    let headers = HeaderMap::new();
    use futures_util::StreamExt;
    let oversized = || {
        ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Import exceeds the resource quota.",
        )
    };
    tokio::time::timeout(std::time::Duration::from_secs(60), async {
        let info = reads::describe(state, actor, agent, uri, true).await?;
        if !attachable(&info) || info["is_collection"] == true {
            return Err(invalid(&headers));
        }
        if info["size"]
            .as_u64()
            .is_some_and(|size| size > limit as u64)
        {
            return Err(oversized());
        }
        let name = info["name"]
            .as_str()
            .ok_or_else(|| invalid(&headers))?
            .to_owned();
        let mime = info["media_type"]
            .as_str()
            .unwrap_or("application/octet-stream")
            .to_owned();
        let response = reads::load(state, actor, agent, uri, true).await?;
        if response.status() != StatusCode::OK {
            return Err(unavailable(&headers));
        }
        let mut stream = response.into_body().into_data_stream();
        let mut bytes = Vec::new();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|_| unavailable(&headers))?;
            if chunk.len() > limit.saturating_sub(bytes.len()) {
                return Err(oversized());
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok((name, mime, bytes))
    })
    .await
    .map_err(|_| unavailable(&headers))?
}

async fn download(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Query(query): Query<Download>,
) -> Result<Response, ApiError> {
    load(&state, &actor, &headers, query).await
}

async fn load(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    query: Download,
) -> Result<Response, ApiError> {
    reads::domain!(state, actor, query, content, query.preview, headers);
    #[cfg(target_os = "linux")]
    if query.uri.starts_with("file://") {
        return super::downloads::content(
            state,
            actor,
            headers,
            query.agent_id,
            &query.uri,
            query.preview,
        )
        .await;
    }
    if super::browser::connected(&query.uri) {
        return super::browser::content(
            state,
            actor,
            query.agent_id,
            &query.uri,
            query.preview,
            headers,
        )
        .await;
    }
    let agent = query.agent_id;
    let (binding, path) = read(
        state,
        actor,
        headers,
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
        .map_err(|error| failure(error, headers))?;
    record(state, actor, headers, agent, &binding, &descriptor(&entry)).await?;
    content::response(binding.files, entry, query.preview, headers)
}

async fn rename(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Query(reference): Query<Reference>,
    Json(request): Json<Rename>,
) -> Result<Json<Value>, ApiError> {
    if super::browser::connected(&reference.uri) {
        return super::browser::mutate(
            &state,
            &actor,
            reference.agent_id,
            &reference.uri,
            Some(&request.name),
            false,
        )
        .await;
    }
    let (tx, binding) = access(&state, &actor, &headers, reference.agent_id, Mode::Edit, MetadataAccess::Browser).await?;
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
    let result = json!({
        "indexing_status":"excluded", "source_uri":uri::resource(&source.path,source.is_dir),
        "uri":uri::resource(&moved.path,source.is_dir), "size":moved.size, "moved":true,
    });
    Ok(Json(
        super::observations::finish_mutation(
            tx,
            reference.agent_id,
            binding.id,
            binding.stamp.as_deref(),
            binding.started_at,
            false,
            result,
        )
        .await,
    ))
}

async fn remove(
    State(state): State<AppState>,
    context: crate::app::dream::events::Context,
    actor: Actor,
    headers: HeaderMap,
    Query(query): Query<Remove>,
) -> Result<Json<Value>, ApiError> {
    if super::browser::connected(&query.uri) {
        return super::browser::mutate(
            &state,
            &actor,
            query.agent_id,
            &query.uri,
            None,
            query.recursive,
        )
        .await;
    }
    #[cfg(target_os = "linux")]
    if query.uri.starts_with("file://") || query.uri.starts_with("document://") {
        return super::downloads::remove(
            &state,
            &actor,
            &headers,
            query.agent_id,
            &query.uri,
            query.recursive,
            context,
        )
        .await;
    }
    let (tx, binding) = access(&state, &actor, &headers, query.agent_id, Mode::Edit, MetadataAccess::Browser).await?;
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
    let result = json!({
        "indexing_status":"excluded","uri":uri::resource(&removed.path,false),
        "operation":"delete","state":removed.state,"size":removed.size,
    });
    Ok(Json(
        super::observations::finish_mutation(
            tx,
            query.agent_id,
            binding.id,
            binding.stamp.as_deref(),
            binding.started_at,
            query.recursive,
            result,
        )
        .await,
    ))
}
/// Check the exact account again after SSH I/O. Only keep bounded metadata.
/// Shared acquisitions can replay these observations without contacting SSH.
async fn record(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    agent: i32,
    binding: &Binding,
    result: &Value,
) -> Result<(), ApiError> {
    let (tx, current) = access(state, actor, headers, agent, Mode::Recheck, binding.access).await?;
    if current.is_none_or(|value| {
        value.id != binding.id || value.files != binding.files || value.indexing != binding.indexing
    }) {
        return Err(unavailable(headers));
    }
    tx.commit().await?;
    if binding.indexing != "known_uris" {
        return Ok(());
    }
    let Some(stamp) = binding.stamp.as_deref() else { return Ok(()) };
    let mut tx = state.pool.begin().await?;
    use super::observations::{Browser, Observation};
    Observation { agent, connection: binding.id, stamp, started: binding.started_at }
        .record(&mut tx, Browser::Console, result)
        .await?;
    tx.commit().await?;
    Ok(())
}
