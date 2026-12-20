//! Persisted maintenance findings and the Memory calendar configuration.

use std::str::FromStr;

use axum::{
    Json, Router,
    extract::{Query, State, rejection::QueryRejection},
    http::{HeaderMap, StatusCode},
    routing::get,
};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::core::{
    http::{ApiError, AppState, localized},
    params,
    user::Actor,
};

use super::{
    access::{authorize_agent, require_read},
    findings::{self, Finding, Policy},
    privileges::READ,
};

const LOOKAHEAD: &str = "MEMORY_TEMPORAL_LOOKAHEAD_HOURS";
const SIMILARITY: &str = "MEMORY_DUPLICATE_SIMILARITY_THRESHOLD";
const AGING_DAYS: &str = "MEMORY_AGING_AFTER_DAYS";
const AGING_MODE: &str = "MEMORY_AGING_MODE";
const CONTRADICTION_MODE: &str = "MEMORY_CONTRADICTION_MODE";

mod recent;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/memory/recent", get(recent::read))
        .route("/api/memory/temporal/defaults", get(temporal_defaults))
        .route("/api/memory/findings", get(findings))
        .route("/api/memory/filter-options", get(filter_options))
        .route("/api/memory/retention/preview", get(retention_preview))
        .route("/api/memory/link-reconciliation", get(link_reconciliation))
        .route("/api/memory/duplicates/preview", get(duplicate_preview))
}

#[derive(Deserialize)]
struct DuplicateQuery {
    agent_id: Option<i32>,
    limit: Option<i64>,
}

async fn duplicate_preview(
    State(state): State<AppState>,
    actor: Actor,
    query: Result<Query<DuplicateQuery>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let Query(query) = query
        .ok()
        .filter(|query| {
            query.agent_id.is_none_or(|agent| agent > 0)
                && (1..=500).contains(&query.limit.unwrap_or(100))
        })
        .ok_or_else(|| ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid duplicate filter."))?;
    let mut db = state.pool.begin().await?;
    authorize_agent(&mut db, &actor, query.agent_id, READ, false).await?;
    let configured = params::stored_value_in(&mut *db, SIMILARITY).await?;
    let threshold = setting::<f64>(SIMILARITY, configured.as_deref())?;

    let report = super::deduplication::preview(
        &mut db, query.agent_id, threshold, query.limit.unwrap_or(100),
    ).await?;
    db.commit().await?;
    Ok(Json(report))
}

#[derive(Deserialize)]
struct RetentionQuery {
    days: Option<i32>,
}

async fn retention_preview(
    State(state): State<AppState>,
    actor: Actor,
    query: Result<Query<RetentionQuery>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let mut db = state.pool.begin().await?;
    authorize_agent(&mut db, &actor, None, READ, false).await?;
    let days = query
        .ok()
        .map(|query| query.days.unwrap_or(365))
        .filter(|days| (0..=36_500).contains(days))
        .ok_or_else(|| ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid retention days."))?;
    let report = super::forgetting::retention_preview(&mut db, days).await?;
    db.commit().await?;
    Ok(Json(report))
}

async fn link_reconciliation(
    State(state): State<AppState>,
    actor: Actor,
) -> Result<Json<Value>, ApiError> {
    const MODE: &str = "MEMORY_LINK_RECONCILIATION_TRIGGER_MODE";
    const HOURS: &str = "MEMORY_LINK_RECONCILIATION_INTERVAL_HOURS";
    const ACCESS: &[&str] = &["DREAM_CONFIG_ACCESS", "DREAM_EDIT", "MEMORY_ADMIN"];
    let mut db = state.pool.begin().await?;
    authorize_agent(&mut db, &actor, None, ACCESS, false).await?;
    let values = params::stored_values_in(&mut *db, &[MODE, HOURS]).await?;
    let mode = setting::<String>(MODE, values.get(MODE).and_then(|v| v.as_deref()))?;
    let hours = setting::<i64>(HOURS, values.get(HOURS).and_then(|v| v.as_deref()))?;
    let report = super::link_reconciliation::status(&mut db, mode, hours).await?;
    db.commit().await?;
    Ok(Json(report))
}

#[derive(Deserialize)]
struct AgentQuery {
    agent_id: i32,
}

async fn filter_options(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    query: Result<Query<AgentQuery>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let mut db = state.pool.begin().await?;
    let access = require_read(&mut db, &actor, &headers, &[]).await?;
    let Query(query) = query.ok().filter(|query| query.agent_id > 0).ok_or_else(|| {
        ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, localized(&headers, [
            "Invalid Agent filter.",
            "Filtre d’agent invalide.",
            "智能体筛选无效。",
        ]))
    })?;
    access.require_agent(&mut db, query.agent_id, &headers).await?;
    sqlx::query("SET LOCAL jit = off").execute(&mut *db).await?;
    static FILTERS: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
        include_str!("library_state/filter_options.sql").replace(
            "/* live Document graph references */",
            &crate::app::document::agent_graph_references_sql(),
        )
    });
    let options = sqlx::query_scalar(&FILTERS)
        .bind(query.agent_id)
        .fetch_one(&mut *db)
        .await?;
    db.commit().await?;
    Ok(Json(options))
}

fn setting<T: FromStr>(name: &str, value: Option<&str>) -> Result<T, ApiError> {
    params::normalized_runtime_value(name, value)
        .and_then(|value| value.parse().ok())
        .ok_or_else(ApiError::internal)
}

async fn temporal_defaults(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let mut db = state.pool.begin().await?;
    require_read(&mut db, &actor, &headers, &[]).await?;
    let configured = params::stored_value_in(&mut *db, LOOKAHEAD).await?;
    let lookahead_hours = setting::<i32>(LOOKAHEAD, configured.as_deref())?;
    db.commit().await?;

    let timezone = super::browse::timezone_name();
    Ok(Json(json!({"timezone": timezone, "lookahead_hours": lookahead_hours})))
}

#[derive(Deserialize)]
struct FindingQuery {
    agent_id: i32,
    item_id: Option<Uuid>,
    finding_status: Option<String>,
    limit: Option<i64>,
}

async fn findings(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    query: Result<Query<FindingQuery>, QueryRejection>,
) -> Result<Json<Vec<Finding>>, ApiError> {
    let mut db = state.pool.begin().await?;
    let access = require_read(&mut db, &actor, &headers, &[]).await?;
    let invalid = || {
        ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            localized(
                &headers,
                [
                    "Invalid Memory findings filter.",
                    "Filtre de constats Mémoire invalide.",
                    "记忆发现筛选无效。",
                ],
            ),
        )
    };
    let Query(query) = query.map_err(|_| invalid())?;
    let status = query.finding_status.as_deref().unwrap_or("pending");
    let limit = query.limit.unwrap_or(500);
    if query.agent_id <= 0
        || !(1..=500).contains(&limit)
        || !matches!(status, "pending" | "applied" | "dismissed" | "obsolete" | "error")
    {
        return Err(invalid());
    }
    access.require_agent(&mut db, query.agent_id, &headers).await?;

    let values =
        params::lock_stored_values(&mut db, &[SIMILARITY, AGING_DAYS, AGING_MODE, CONTRADICTION_MODE])
            .await?;
    let value = |name| values.get(name).and_then(|value| value.as_deref());
    let policy = Policy {
        similarity: setting(SIMILARITY, value(SIMILARITY))?,
        aging_days: setting(AGING_DAYS, value(AGING_DAYS))?,
        aging: setting::<String>(AGING_MODE, value(AGING_MODE))? != "off",
        contradiction: setting::<String>(CONTRADICTION_MODE, value(CONTRADICTION_MODE))? != "off",
    };
    let findings = findings::list(&mut db, query.agent_id, status, query.item_id, limit, policy).await?;
    db.commit().await?;
    Ok(Json(findings))
}
