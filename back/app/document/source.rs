//! Native source recovery does not require the editor or format plugin to be loaded.

use axum::{
    Json, Router,
    body::Body,
    extract::{Path, Query, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::Response,
    routing::get,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{FromRow, PgConnection, PgPool};
use uuid::Uuid;

use crate::core::{
    authorize,
    http::{ApiError, AppState},
    user::Actor,
};

pub(super) mod diff;

use super::live_acl::{READ as ACCESS, Reader};

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/documents/{document_id}", get(detail))
        .route("/api/documents/{document_id}/source", get(source))
        .route(
            "/api/documents/{document_id}/content-revisions",
            get(history),
        )
        .route(
            "/api/documents/{document_id}/content-revisions/{revision}",
            get(revision_detail),
        )
}

#[derive(Deserialize)]
struct SourceQuery {
    agent_id: Option<i32>,
    revision: Option<i32>,
    export_format: Option<String>,
}

#[derive(sqlx::FromRow)]
struct Snapshot {
    allowed: bool,
    agent_id: Option<i32>,
    current: bool,
    document_format: String,
    format_version: i32,
    provider_code: Option<String>,
    resource_id: Option<String>,
    content: Option<String>,
    file_id: Option<Uuid>,
    content_hash: Option<String>,
    media_type: Option<String>,
    content_type: Option<String>,
    detail: Option<Value>,
}

#[derive(Deserialize)]
struct DetailQuery {
    agent_id: Option<i32>,
}

#[derive(Deserialize)]
struct HistoryQuery {
    limit: Option<i64>,
    offset: Option<i64>,
}

#[derive(sqlx::FromRow)]
struct HistoryPage {
    allowed: bool,
    total: i64,
    items: Value,
}

#[derive(sqlx::FromRow)]
struct RevisionSnapshot {
    allowed: bool,
    metadata: Option<Value>,
    provider_code: Option<String>,
    resource_id: Option<String>,
    content: Option<String>,
    file_id: Option<Uuid>,
    content_type: Option<String>,
    media_type: Option<String>,
}

#[derive(sqlx::FromRow)]
struct Current {
    revision: i32,
    content_hash: String,
    #[sqlx(rename = "current_media")]
    media_type: String,
    #[sqlx(rename = "current_type")]
    content_type: String,
    #[sqlx(rename = "current_content")]
    content: Option<String>,
    #[sqlx(rename = "current_file")]
    file_id: Option<Uuid>,
    #[sqlx(rename = "current_provider")]
    provider_code: String,
    #[sqlx(rename = "current_resource")]
    resource_id: String,
}

struct History<'a> {
    db: &'a mut PgConnection,
    user: i32,
    reader: Reader,
}

impl<'a> History<'a> {
    async fn open(db: &'a mut PgConnection, actor: &Actor, headers: &HeaderMap) -> Result<Self, ApiError> {
        let reader = Reader::load(db, actor).await?
            .ok_or_else(|| authorize::missing_privileges(headers, ACCESS))?;
        Ok(Self { db, user: actor.user.id, reader })
    }

    async fn revision(
        self,
        id: Uuid,
        revision: i32,
        compare: bool,
    ) -> Result<(RevisionSnapshot, Option<Current>), ApiError> {
        // Read a diff from one live snapshot. A plain revision read never
        // selects the current payload, and a binary diff needs only hashes.
        let query = if compare {
            concat!(
                include_str!("access.sql"), ", previous AS (", include_str!("history-detail.sql"),
                ") SELECT p.*,d.revision,d.content_hash,d.media_type AS current_media,
                     d.content_type AS current_type,d.file_id AS current_file,
                     d.provider_code AS current_provider,d.resource_id AS current_resource,
                     CASE WHEN p.metadata IS NOT NULL AND p.content_type IS DISTINCT FROM 'binary'
                           AND d.content_type<>'binary' THEN d.content END AS current_content
                   FROM previous p JOIN public.documents d ON d.id=$1 WHERE p.allowed"
            )
        } else {
            concat!(include_str!("access.sql"), include_str!("history-detail.sql"))
        };
        let row = sqlx::query(query)
            .bind(id).bind(self.user).bind(None::<i32>)
            .bind(self.reader.process_admin).bind(self.reader.global).bind(true)
            .bind(revision).fetch_optional(self.db).await?.ok_or_else(denied)?;
        let previous = RevisionSnapshot::from_row(&row)?;
        if !previous.allowed {
            return Err(denied());
        }
        let current = compare.then(|| Current::from_row(&row)).transpose()?;
        Ok((previous, current))
    }

    async fn page(self, id: Uuid, limit: i64, offset: i64) -> Result<HistoryPage, ApiError> {
        let mut page = sqlx::query_as::<_, HistoryPage>(concat!(
            include_str!("access.sql"),
            include_str!("history.sql")
        ))
        .bind(id)
        .bind(self.user)
        .bind(Option::<i32>::None)
        .bind(self.reader.process_admin)
        .bind(self.reader.global)
        .bind(true)
        .bind(limit)
        .bind(offset)
        .fetch_optional(self.db)
        .await?
        .filter(|page| page.allowed)
        .ok_or_else(denied)?;
        for item in page.items.as_array_mut().ok_or_else(ApiError::internal)? {
            normalize_dates(item)?;
        }
        Ok(page)
    }
}

async fn revision_detail(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path((id, revision)): Path<(Uuid, i32)>,
) -> Result<Json<Value>, ApiError> {
    let mut db = state.pool.acquire().await?;
    let (row, _) = History::open(&mut db, &actor, &headers).await?.revision(id, revision, false).await?;
    let mut metadata = row.metadata.ok_or_else(|| {
        ApiError::new(
            StatusCode::NOT_FOUND,
            "Document content revision not found.",
        )
    })?;
    let bytes = read_content(
        &mut db,
        row.provider_code.as_deref(),
        row.resource_id.as_deref(),
        row.content,
        row.file_id,
    )
    .await?;
    let content_type = row.content_type.as_deref().ok_or_else(ApiError::internal)?;
    let media_type = row.media_type.as_deref().ok_or_else(ApiError::internal)?;
    normalize_dates(&mut metadata)?;
    metadata["content"] = if content_type == "text" {
        json!(std::str::from_utf8(&bytes).map_err(|_| ApiError::internal())?)
    } else {
        json!("")
    };
    metadata["payload"] = payload(&bytes, content_type, media_type);
    Ok(Json(metadata))
}

async fn history(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Query(input): Query<HistoryQuery>,
) -> Result<Json<Value>, ApiError> {
    let mut db = state.pool.acquire().await?;
    let history = History::open(&mut db, &actor, &headers).await?;
    let limit = input.limit.unwrap_or(50);
    let offset = input.offset.unwrap_or_default();
    if !(1..=500).contains(&limit) || offset < 0 {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid revision pagination",
        ));
    }
    let page = history.page(id, limit, offset).await?;
    Ok(Json(
        json!({"items":page.items,"total":page.total,"limit":limit,"offset":offset,
        "has_more":offset.saturating_add(limit) < page.total}),
    ))
}

async fn detail(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Query(input): Query<DetailQuery>,
) -> Result<Json<Value>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, ACCESS).await?;
    if input.agent_id.is_some_and(|id| id < 1) {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid agent identity",
        ));
    }
    let (mut db, mut snapshot) = load(&state.pool, &actor, id, input.agent_id, None, true).await?;
    match snapshot.document_format.as_str() {
        "process" => return Err(ApiError::new(StatusCode::NOT_FOUND, "Document not found")),
        "dataset" => {
            return Ok(Json(
                json!({"resource_type":"dataset", "resource_uri":format!("data://{id}")}),
            ));
        }
        _ => {}
    }
    let mut item = snapshot.detail.take().ok_or_else(ApiError::internal)?;
    let agent_id = snapshot.agent_id;
    let content_type = snapshot
        .content_type
        .take()
        .ok_or_else(ApiError::internal)?;
    let (bytes, media_type) = snapshot.read(&mut db).await?;
    normalize_dates(&mut item)?;
    item["payload"] = payload(&bytes, &content_type, &media_type);
    Ok(Json(json!({"item":item, "agent_id":agent_id})))
}

/// SQL builds the response envelope as JSONB. Apply the same UTC wire
/// representation as typed responses, without touching user-supplied metadata.
pub(super) fn normalize_dates(item: &mut Value) -> Result<(),ApiError> {
    for name in ["created_at","updated_at","last_accessed_at","valid_from","valid_until"] {
        if let Some(value) = item.get_mut(name).filter(|v| !v.is_null()) {
            let time = value.as_str().and_then(|v| v.parse::<chrono::DateTime<chrono::Utc>>().ok())
                .ok_or_else(ApiError::internal)?;
            *value = crate::core::http::timestamp(&time,serde_json::value::Serializer)
                .map_err(|_| ApiError::internal())?;
        }
    }
    Ok(())
}

fn payload(bytes: &[u8], content_type: &str, media_type: &str) -> Value {
    if (content_type == "text" || media_type.starts_with("text/"))
        && let Ok(text) = std::str::from_utf8(bytes)
    {
        json!({"text":text, "base64":null})
    } else {
        json!({"text":null, "base64":STANDARD.encode(bytes)})
    }
}

async fn source(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Query(input): Query<SourceQuery>,
) -> Result<Response, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, ACCESS).await?;
    if input.agent_id.is_some_and(|id| id < 1)
        || input.revision.is_some_and(|revision| revision < 1)
        || input
            .export_format
            .as_ref()
            .is_some_and(|format| !(1..=32).contains(&format.chars().count()))
    {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid source parameters",
        ));
    }
    let (mut db, snapshot) = load(
        &state.pool,
        &actor,
        id,
        input.agent_id,
        input.revision,
        false,
    )
    .await?;
    if input.export_format.is_some() && (snapshot.document_format != "mindmap" || snapshot.format_version != 1) {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "This document format does not support the requested conversion",
        ));
    }
    let (content, media_type) = snapshot.read(&mut db).await?;
    drop(db);
    let (content, media_type, extension) = if let Some(target) = input.export_format {
        let (bytes, mime, extension) = tokio::task::spawn_blocking(move ||
            super::mindmap_summary::export::convert(&content,&target))
            .await.map_err(|_| ApiError::internal())?
            .map_err(|detail| ApiError::new(StatusCode::UNPROCESSABLE_ENTITY,detail))?;
        (bytes,mime.to_string(),extension)
    } else {
        (content,media_type,"")
    };
    let media_type = if media_type.starts_with("text/") && !media_type.contains(';') {
        format!("{media_type}; charset=utf-8")
    } else {
        media_type
    };
    let mut response = Response::new(Body::from(content));
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_str(&media_type).map_err(|_| ApiError::internal())?,
    );
    response.headers_mut().insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_str(&format!("attachment; filename=\"document-source{extension}\""))
            .map_err(|_| ApiError::internal())?,
    );
    Ok(response)
}

async fn load(
    pool: &PgPool,
    actor: &Actor,
    id: Uuid,
    agent: Option<i32>,
    revision: Option<i32>,
    detail: bool,
) -> Result<(sqlx::pool::PoolConnection<sqlx::Postgres>, Snapshot), ApiError> {
    let mut db = pool.acquire().await?;
    // Managed detail admission precedes validation of an explicitly selected
    // Agent. An inaccessible document must not reveal whether that Agent exists.
    if detail && agent.is_some() {
        let all_agents = authorize::check_any_in(&mut *db, actor, &["AGENT_MANAGE_ALL"]).await?;
        let admitted = sqlx::query_scalar::<_,bool>(concat!(include_str!("access.sql"),
            "SELECT allowed FROM access"))
            .bind(id).bind(actor.user.id).bind(None::<i32>).bind(false).bind(all_agents)
            .bind(true).fetch_optional(&mut *db).await?;
        if admitted != Some(true) {
            return Err(denied());
        }
    }
    let (global, process_admin) = scope(&mut db, actor, agent, detail).await?;
    let snapshot = sqlx::query_as::<_, Snapshot>(concat!(
        include_str!("access.sql"),
        include_str!("source.sql"),
        include_str!("public-fields.sql"),
        include_str!("source-tail.sql")
    ))
    .bind(id)
    .bind(actor.user.id)
    .bind(agent)
    .bind(process_admin)
    .bind(global)
    .bind(detail)
    .bind(revision)
    .bind(detail)
    .fetch_optional(&mut *db)
    .await?
    .ok_or_else(|| {
        if detail {
            denied()
        } else {
            ApiError::new(StatusCode::NOT_FOUND, "Document not found")
        }
    })?;
    if !snapshot.allowed {
        return Err(denied());
    }
    if snapshot.provider_code.is_none() {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            "Document revision not found",
        ));
    }
    Ok((db, snapshot))
}

fn denied() -> ApiError {
    ApiError::new(StatusCode::FORBIDDEN, "Document access denied")
}

pub(super) async fn scope(
    db: &mut PgConnection,
    actor: &Actor,
    agent: Option<i32>,
    managed_fallback: bool,
) -> Result<(bool, bool), ApiError> {
    let grants = authorize::granted_codes_in(&mut *db, actor, &["AGENT_MANAGE_ALL", "PROCESS_ADMIN"]).await?;
    let global = (agent.is_some() || managed_fallback) && grants.contains("AGENT_MANAGE_ALL");
    if let Some(agent) = agent {
        require_agent(db, actor, agent, global).await?;
    }
    let process_admin = agent.is_none() && grants.contains("PROCESS_ADMIN");
    Ok((global, process_admin))
}

pub(super) async fn require_agent(
    db: &mut PgConnection,
    actor: &Actor,
    agent: i32,
    global: bool,
) -> Result<(), ApiError> {
    if !crate::app::agent::managed(db, agent, actor.user.id, global).await? {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "Agent not found"));
    }
    Ok(())
}

impl Snapshot {
    async fn read(self, db: &mut PgConnection) -> Result<(Vec<u8>, String), ApiError> {
        let content = read_content(
            db,
            self.provider_code.as_deref(),
            self.resource_id.as_deref(),
            self.content,
            self.file_id,
        )
        .await?;
        if self.current
            && self.content_hash.as_deref() != Some(hex::encode(Sha256::digest(&content)).as_str())
        {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "Document content does not match its resource",
            ));
        }
        Ok((content, self.media_type.ok_or_else(ApiError::internal)?))
    }
}

pub(super) async fn read_content(
    db: &mut PgConnection,
    provider: Option<&str>,
    resource: Option<&str>,
    content: Option<String>,
    file: Option<Uuid>,
) -> Result<Vec<u8>, ApiError> {
    match (provider, content) {
        (Some("native"), Some(text)) => Ok(text.into_bytes()),
        (Some("native"), None) => {
            let id = file.ok_or_else(ApiError::internal)?;
            if resource != Some(id.to_string().as_str()) {
                return Err(ApiError::internal());
            }
            read_file(db, id).await
        }
        _ => Err(ApiError::internal()),
    }
}

#[cfg(target_os = "linux")]
async fn read_file(db: &mut PgConnection, id: Uuid) -> Result<Vec<u8>, ApiError> {
    use crate::core::storage::{configured_file_root, read_immutable_file};

    let root = configured_file_root().ok_or_else(ApiError::internal)?;
    read_immutable_file(db, &root, id).await.map_err(|error| {
        tracing::error!(?id, ?error, "Document source file could not be read");
        ApiError::internal()
    })
}

#[cfg(not(target_os = "linux"))]
async fn read_file(_db: &mut PgConnection, _id: Uuid) -> Result<Vec<u8>, ApiError> {
    Err(ApiError::internal())
}
