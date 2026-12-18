use axum::{
    Json, Router,
    extract::{
        Path, Query, State,
        rejection::{JsonRejection, PathRejection, QueryRejection},
    },
    http::{HeaderMap, StatusCode},
    routing::{delete, get, patch},
};
use serde::Deserialize;
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::core::{
    authorize,
    http::{ApiError, AppState, localized},
    user::Actor,
};

use super::{
    privileges::{ACCESS, EDIT, PURGE},
    read::{self, Detail, Filters, Incident, Page, Pattern, Review, Summary},
};

#[cfg(test)]
mod tests;

const READ_PRIVILEGES: &[&str] = &[ACCESS, EDIT];

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/incidents", get(incidents))
        .route("/api/incidents/metrics", get(performance))
        .route("/api/incidents/recent", get(recent))
        .route("/api/incidents/{incident_id}", get(detail))
        .route("/api/incidents/patterns", get(patterns))
        .route(
            "/api/incidents/patterns/{pattern_id}",
            patch(review).delete(purge_pattern),
        )
        .route("/api/incidents/cleanup", delete(purge))
}

async fn performance(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<impl axum::response::IntoResponse, ApiError> {
    if !authorize::check_any(&state.pool, &actor, READ_PRIVILEGES).await? {
        return Err(forbidden(&headers));
    }
    Ok((
        [
            ("cache-control", "no-store"),
            ("content-type", "text/plain; version=0.0.4; charset=utf-8"),
        ],
        crate::core::http::performance::render(&state.pool).await,
    ))
}

#[derive(Deserialize)]
struct IncidentQuery {
    #[serde(default = "first_page")]
    page: i64,
    #[serde(default = "default_page_size")]
    page_size: i64,
    kind: Option<String>,
    category: Option<String>,
    recovered: Option<String>,
    search: Option<String>,
}

#[derive(Deserialize)]
struct PatternQuery {
    #[serde(default = "first_page")]
    page: i64,
    #[serde(default = "default_page_size")]
    page_size: i64,
    kind: Option<String>,
    status: Option<String>,
    search: Option<String>,
}

#[derive(Deserialize)]
struct RecentQuery {
    #[serde(default = "default_recent_page_size")]
    page_size: i64,
}

const fn first_page() -> i64 {
    1
}
const fn default_page_size() -> i64 {
    50
}
const fn default_recent_page_size() -> i64 {
    5
}

fn valid_page(page: i64, size: i64) -> bool {
    page > 0 && (1..=500).contains(&size)
}

fn bounded(text: &Option<String>, size: usize) -> bool {
    text.as_ref()
        .is_none_or(|value| !value.contains('\0') && value.chars().take(size + 1).count() <= size)
}

fn not_empty(text: &Option<String>) -> Option<&str> {
    text.as_deref().filter(|s| !s.is_empty())
}

fn recovered_filter(value: Option<&str>) -> Result<Option<bool>, ()> {
    match value.map(str::to_ascii_lowercase).as_deref() {
        None => Ok(None),
        Some("true" | "1" | "yes" | "y" | "on" | "t") => Ok(Some(true)),
        Some("false" | "0" | "no" | "n" | "off" | "f") => Ok(Some(false)),
        _ => Err(()),
    }
}

async fn incidents(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    query: Result<Query<IncidentQuery>, QueryRejection>,
) -> Result<Json<Page<Incident>>, ApiError> {
    let mut tx = read_transaction(&state.pool, &actor, &headers).await?;
    let Query(query) = query.map_err(|_| invalid(&headers))?;
    if !valid_page(query.page, query.page_size)
        || !bounded(&query.kind, 20)
        || !bounded(&query.category, 60)
        || !bounded(&query.search, 300)
    {
        return Err(invalid(&headers));
    }
    let filters = Filters {
        kind: not_empty(&query.kind),
        category: not_empty(&query.category),
        recovered: recovered_filter(query.recovered.as_deref()).map_err(|_| invalid(&headers))?,
        search: query.search.as_deref(),
        ..Filters::default()
    };
    let page = read::incidents(&mut tx, query.page, query.page_size, filters).await?;
    tx.commit().await?;
    Ok(Json(page))
}

async fn recent(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    query: Result<Query<RecentQuery>, QueryRejection>,
) -> Result<Json<Page<Summary>>, ApiError> {
    let mut tx = read_transaction(&state.pool, &actor, &headers).await?;
    let Query(query) = query.map_err(|_| invalid(&headers))?;
    if !(1..=50).contains(&query.page_size) {
        return Err(invalid(&headers));
    }
    let page = read::recent(&mut tx, query.page_size).await?;
    tx.commit().await?;
    Ok(Json(page))
}

async fn detail(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    path: Result<Path<Uuid>, PathRejection>,
) -> Result<Json<Detail>, ApiError> {
    let mut tx = read_transaction(&state.pool, &actor, &headers).await?;
    let Path(id) = path.map_err(|_| invalid(&headers))?;
    let incident = read::detail(&mut tx, id, None).await?.ok_or_else(|| {
        ApiError::new(
            StatusCode::NOT_FOUND,
            localized(
                &headers,
                [
                    "Failure incident not found",
                    "Incident introuvable",
                    "未找到故障事件",
                ],
            ),
        )
    })?;
    tx.commit().await?;
    Ok(Json(incident))
}

async fn patterns(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    query: Result<Query<PatternQuery>, QueryRejection>,
) -> Result<Json<Page<Pattern>>, ApiError> {
    let mut tx = read_transaction(&state.pool, &actor, &headers).await?;
    let Query(query) = query.map_err(|_| invalid(&headers))?;
    if !valid_page(query.page, query.page_size)
        || !bounded(&query.kind, 20)
        || !bounded(&query.status, 30)
        || !bounded(&query.search, 300)
    {
        return Err(invalid(&headers));
    }
    let page = read::patterns(
        &mut tx,
        query.page,
        query.page_size,
        not_empty(&query.kind),
        not_empty(&query.status),
        query.search.as_deref(),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(page))
}

async fn review(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    path: Result<Path<Uuid>, PathRejection>,
    body: Result<Json<Review>, JsonRejection>,
) -> Result<Json<Pattern>, ApiError> {
    let mut tx = write_transaction(&state.pool, &actor, &headers, EDIT).await?;
    let Path(id) = path.map_err(|_| invalid(&headers))?;
    let Json(update) = body.map_err(|_| invalid(&headers))?;
    if !update.validate() {
        return Err(invalid(&headers));
    }
    let result = read::review(&mut tx, id, update).await?.ok_or_else(|| {
        ApiError::new(
            StatusCode::NOT_FOUND,
            localized(
                &headers,
                [
                    "Failure pattern not found",
                    "Motif d’incident introuvable",
                    "未找到故障模式",
                ],
            ),
        )
    })?;
    tx.commit().await?;
    Ok(Json(result))
}

async fn purge(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    let mut tx = write_transaction(&state.pool, &actor, &headers, PURGE).await?;
    read::purge(&mut tx).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn purge_pattern(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    path: Result<Path<Uuid>, PathRejection>,
) -> Result<StatusCode, ApiError> {
    let mut tx = write_transaction(&state.pool, &actor, &headers, PURGE).await?;
    let Path(id) = path.map_err(|_| invalid(&headers))?;
    read::purge_pattern(&mut tx, id).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn read_transaction<'a>(
    pool: &'a PgPool,
    actor: &Actor,
    headers: &HeaderMap,
) -> Result<Transaction<'a, Postgres>, ApiError> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await?;
    if !authorize::check_any_in(&mut *tx, actor, READ_PRIVILEGES).await? {
        return Err(forbidden(headers));
    }
    Ok(tx)
}

async fn write_transaction<'a>(
    pool: &'a PgPool,
    actor: &Actor,
    headers: &HeaderMap,
    privilege: &str,
) -> Result<Transaction<'a, Postgres>, ApiError> {
    let mut tx = pool.begin().await?;
    if actor.web_session {
        actor.lock_web_session(&mut tx, headers).await?;
    }
    if !authorize::lock_any(&mut tx, actor.user.id, actor.role_id, &[privilege]).await? {
        return Err(forbidden(headers));
    }
    Ok(tx)
}

fn forbidden(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::FORBIDDEN,
        localized(
            headers,
            [
                "Missing privilege for the failure journal",
                "Privilège manquant pour le journal des incidents",
                "缺少故障日志权限",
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
                "Invalid failure journal input",
                "Paramètre du journal des incidents invalide",
                "故障日志参数无效",
            ],
        ),
    )
}
