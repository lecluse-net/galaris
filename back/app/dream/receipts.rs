//! Global Dream history. Both grants, the filtered count and the previews
//! are read from a single snapshot, even during scheduler updates.
use axum::{
    Json, Router,
    extract::{Path, Query, State, rejection::QueryRejection},
    http::StatusCode,
    routing::get,
};
use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, PgConnection};
use uuid::Uuid;

use crate::core::{
    authorize,
    http::{ApiError, AppState, query_flag, timestamp},
    user::Actor,
};

mod manual;
pub(super) use manual::{Manual, ManualState};
#[cfg(test)]
mod tests;

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .merge(super::events::api::routes())
        .route(
            "/api/dream/memory/{item_id}/actions/{action}",
            axum::routing::post(super::manual::run)
                .layer(axum::extract::DefaultBodyLimit::max(64 * 1024 * 1024)),
        )
        .route("/api/dream/runtime", get(super::monitoring::runtime))
        .route("/api/dream/overview", get(super::monitoring::overview))
        .route("/api/dream/receipts", get(list))
        .route("/api/dream/receipts/{receipt_id}", get(detail))
        .route("/api/dream/topic-assignment", get(super::topic::audit))
        .route(
            "/api/dream/memory/{item_id}/actions",
            get(super::actions::available),
        )
}

#[derive(Deserialize, Default)]
struct Filters {
    page: Option<i64>,
    page_size: Option<i64>,
    status: Option<String>,
    active: Option<String>,
    date_from: Option<NaiveDate>,
    date_to: Option<NaiveDate>,
    mechanism: Option<String>,
    search: Option<String>,
}

#[derive(Serialize)]
struct Page {
    items: Vec<Summary>,
    total: i64,
    page: i64,
    page_size: i64,
}

#[derive(FromRow, Serialize)]
struct Summary {
    id: Uuid,
    mechanism_key: String,
    subject_kind: String,
    subject_id: String,
    status: String,
    attempts: i32,
    result_count: i32,
    cost: f64,
    #[serde(serialize_with = "timestamp")]
    created_at: DateTime<Utc>,
    #[serde(serialize_with = "timestamp")]
    updated_at: DateTime<Utc>,
    #[serde(serialize_with = "timestamp")]
    available_at: DateTime<Utc>,
    subject_preview: Option<String>,
    work_label: Option<String>,
    work_status: Option<String>,
    agent_id: Option<i32>,
}

fn invalid() -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        "Invalid Dream receipt query",
    )
}

async fn list(
    State(state): State<AppState>,
    actor: Actor,
    query: Result<Query<Filters>, QueryRejection>,
) -> Result<Json<Page>, ApiError> {
    let mut tx = monitoring(&state, &actor).await?;
    let Query(filters) = query.map_err(|_| invalid())?;
    let result = read_page(&mut tx, filters).await?;
    tx.commit().await?;
    Ok(Json(result))
}

pub(super) async fn monitoring(
    state: &AppState,
    actor: &Actor,
) -> Result<sqlx::Transaction<'static, sqlx::Postgres>, ApiError> {
    let mut tx = state
        .pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .await?;
    let grants =
        authorize::granted_codes_in(&mut *tx, actor, &["DREAM_ACCESS", "AGENT_MANAGE_ALL"]).await?;
    if !grants.contains("DREAM_ACCESS") {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Missing privilege: DREAM_ACCESS",
        ));
    }
    if !grants.contains("AGENT_MANAGE_ALL") {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Global Agent management is required",
        ));
    }
    Ok(tx)
}

#[derive(Serialize, FromRow)]
struct Context {
    lease_owner: Option<String>,
    #[serde(serialize_with = "crate::core::http::optional_timestamp")]
    lease_expires_at: Option<DateTime<Utc>>,
    last_error: Option<String>,
    prepared_payload: Option<serde_json::Value>,
}

#[derive(Serialize, FromRow)]
struct Detail {
    #[serde(flatten)]
    #[sqlx(flatten)]
    summary: Summary,
    #[serde(flatten)]
    #[sqlx(flatten)]
    context: Context,
    #[sqlx(skip)]
    llm_calls: Vec<crate::app::llm::CallRead>,
}

async fn detail(
    State(state): State<AppState>,
    actor: Actor,
    Path(id): Path<String>,
) -> Result<Json<Detail>, ApiError> {
    let mut tx = monitoring(&state, &actor).await?;
    let id = Uuid::parse_str(&id).map_err(|_| invalid())?;
    let detail = read_detail(&mut tx, id)
        .await?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Dream receipt not found."))?;
    tx.commit().await?;
    Ok(Json(detail))
}

async fn read_detail(db: &mut PgConnection, id: Uuid) -> Result<Option<Detail>, sqlx::Error> {
    // Keep the payload and lease columns out of the list projection.
    let Some(mut detail) = sqlx::query_as::<_, Detail>(concat!(
        "SELECT s.*, r.lease_owner, r.lease_expires_at, r.last_error, r.prepared_payload FROM (",
        include_str!("receipts/summaries.sql"),
        ") s JOIN public.dream_receipts r ON r.id=s.id"
    ))
    .bind([id].as_slice())
    .fetch_optional(&mut *db)
    .await? else {
        return Ok(None);
    };
    let summary = &detail.summary;
    let is_work = matches!(summary.subject_kind.as_str(), "work" | "work_outcome");
    let work = is_work
        .then(|| summary.subject_id.split(':').next()?.parse::<Uuid>().ok())
        .flatten();
    detail.llm_calls = crate::app::llm::dream_receipt_calls(
        db,
        &format!("dream-receipt:{id}"),
        summary.created_at,
        summary.updated_at,
        work,
        !is_work || work.is_some(),
    )
    .await?;
    Ok(Some(detail))
}

async fn read_page(db: &mut PgConnection, filters: Filters) -> Result<Page, ApiError> {
    let page = filters.page.unwrap_or(1);
    let page_size = filters.page_size.unwrap_or(50);
    if page < 1
        || !(1..=500).contains(&page_size)
        || !matches!(
            filters.status.as_deref(),
            None | Some("running" | "retry" | "success" | "error")
        )
        || filters
            .mechanism
            .as_ref()
            .is_some_and(|s| s.chars().count() > 100)
        || filters
            .search
            .as_ref()
            .is_some_and(|s| s.chars().count() > 200)
    {
        return Err(invalid());
    }
    let offset = (page - 1).checked_mul(page_size).ok_or_else(invalid)?;
    let search = filters
        .search
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| format!("%{s}%"));
    let (total, ids): (i64, Vec<Uuid>) = sqlx::query_as(include_str!("receipts/page.sql"))
        .bind(filters.status)
        .bind(query_flag(filters.active.as_deref())?)
        .bind(filters.date_from)
        .bind(filters.date_to)
        .bind(filters.mechanism.filter(|s| !s.is_empty()))
        .bind(search)
        .bind(offset)
        .bind(page_size)
        .fetch_one(&mut *db)
        .await?;
    let items = if ids.is_empty() {
        Vec::new()
    } else {
        sqlx::query_as(include_str!("receipts/summaries.sql"))
            .bind(ids)
            .fetch_all(db)
            .await?
    };
    Ok(Page {
        items,
        total,
        page,
        page_size,
    })
}
