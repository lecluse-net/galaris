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
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use crate::core::{
    authorize,
    http::{ApiError, AppState},
    user::Actor,
};

const ACCESS: &[&str] = &["DOCUMENT_ACCESS", "DOCUMENT_EDIT", "DOCUMENT_ADMIN"];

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

async fn revision_detail(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path((id, revision)): Path<(Uuid, i32)>,
) -> Result<Json<Value>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, ACCESS).await?;
    let mut db = state.pool.acquire().await?;
    let (global, process_admin) = scope(&mut db, &actor, None, true).await?;
    let row = sqlx::query_as::<_, RevisionSnapshot>(concat!(
        include_str!("access.sql"),
        include_str!("history-detail.sql")
    ))
    .bind(id)
    .bind(actor.user.id)
    .bind(Option::<i32>::None)
    .bind(process_admin)
    .bind(global)
    .bind(true)
    .bind(revision)
    .fetch_optional(&mut *db)
    .await?
    .filter(|row| row.allowed)
    .ok_or_else(denied)?;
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
    authorize::require_any(&state.pool, &actor, &headers, ACCESS).await?;
    let limit = input.limit.unwrap_or(50);
    let offset = input.offset.unwrap_or_default();
    if !(1..=500).contains(&limit) || offset < 0 {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid revision pagination",
        ));
    }
    let mut db = state.pool.acquire().await?;
    let (global, process_admin) = scope(&mut db, &actor, None, true).await?;
    let page = sqlx::query_as::<_, HistoryPage>(concat!(
        include_str!("access.sql"),
        include_str!("history.sql")
    ))
    .bind(id)
    .bind(actor.user.id)
    .bind(Option::<i32>::None)
    .bind(process_admin)
    .bind(global)
    .bind(true)
    .bind(limit)
    .bind(offset)
    .fetch_optional(&mut *db)
    .await?
    .filter(|page| page.allowed)
    .ok_or_else(denied)?;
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
    item["payload"] = payload(&bytes, &content_type, &media_type);
    Ok(Json(json!({"item":item, "agent_id":agent_id})))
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
    if input.export_format.is_some() {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "This document format does not support the requested conversion",
        ));
    }
    let (content, media_type) = snapshot.read(&mut db).await?;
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
        HeaderValue::from_static("attachment; filename=\"document-source\""),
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
    let global = (agent.is_some() || managed_fallback)
        && authorize::check_any_in(&mut *db, actor, &["AGENT_MANAGE_ALL"]).await?;
    if let Some(agent) = agent {
        let managed: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT FROM public.agents WHERE id = $1 AND deleted_at IS NULL AND ($3 OR user_id = $2))",
        ).bind(agent).bind(actor.user.id).bind(global).fetch_one(&mut *db).await?;
        if !managed {
            return Err(ApiError::new(StatusCode::NOT_FOUND, "Agent not found"));
        }
    }
    let process_admin =
        agent.is_none() && authorize::check_any_in(&mut *db, actor, &["PROCESS_ADMIN"]).await?;
    Ok((global, process_admin))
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
