//! Persisted maintenance findings and the Memory calendar configuration.

use std::str::FromStr;

use axum::{
    Json, Router,
    extract::{Query, State, rejection::QueryRejection},
    http::{HeaderMap, StatusCode},
    routing::get,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::core::{
    http::{ApiError, AppState, localized},
    params,
    user::Actor,
};

use super::router::{require_agent_scope, require_read};

const LOOKAHEAD: &str = "MEMORY_TEMPORAL_LOOKAHEAD_HOURS";
const SIMILARITY: &str = "MEMORY_DUPLICATE_SIMILARITY_THRESHOLD";
const AGING_DAYS: &str = "MEMORY_AGING_AFTER_DAYS";
const AGING_MODE: &str = "MEMORY_AGING_MODE";
const CONTRADICTION_MODE: &str = "MEMORY_CONTRADICTION_MODE";

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/memory/temporal/defaults", get(temporal_defaults))
        .route("/api/memory/findings", get(findings))
        .route("/api/memory/filter-options", get(filter_options))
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
    require_read(&mut db, &actor, &headers).await?;
    let Query(query) = query.ok().filter(|query| query.agent_id > 0).ok_or_else(|| {
        ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, localized(&headers, [
            "Invalid Agent filter.",
            "Filtre d’agent invalide.",
            "智能体筛选无效。",
        ]))
    })?;
    require_agent_scope(&mut db, &actor, query.agent_id, &headers).await?;
    sqlx::query("SET LOCAL jit = off").execute(&mut *db).await?;
    let sql = include_str!("library_state/filter_options.sql").replace(
        "/* live Document graph references */",
        &crate::app::document::agent_graph_references_sql(),
    );
    let options = sqlx::query_scalar(&sql)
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
    require_read(&mut db, &actor, &headers).await?;
    let configured = params::stored_value_in(&mut *db, LOOKAHEAD).await?;
    let lookahead_hours = setting::<i32>(LOOKAHEAD, configured.as_deref())?;
    db.commit().await?;

    let tz = std::env::var("TZ").unwrap_or_default();
    let timezone = tz.trim();
    let timezone = if timezone.parse::<chrono_tz::Tz>().is_ok() {
        timezone
    } else {
        "UTC"
    };
    Ok(Json(json!({"timezone": timezone, "lookahead_hours": lookahead_hours})))
}

#[derive(Deserialize)]
struct FindingQuery {
    agent_id: i32,
    item_id: Option<Uuid>,
    finding_status: Option<String>,
    limit: Option<i64>,
}

#[derive(Serialize, sqlx::FromRow)]
struct Finding {
    id: Uuid,
    kind: String,
    primary_item_id: Uuid,
    related_item_id: Option<Uuid>,
    primary_revision: i32,
    related_revision: Option<i32>,
    score: Option<f64>,
    threshold: f64,
    proposed_action: String,
    status: String,
    details: Value,
    detected_at: DateTime<Utc>,
    resolved_at: Option<DateTime<Utc>>,
}

async fn findings(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    query: Result<Query<FindingQuery>, QueryRejection>,
) -> Result<Json<Vec<Finding>>, ApiError> {
    let mut db = state.pool.begin().await?;
    require_read(&mut db, &actor, &headers).await?;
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
    require_agent_scope(&mut db, &actor, query.agent_id, &headers).await?;

    let values =
        params::lock_stored_values(&mut db, &[SIMILARITY, AGING_DAYS, AGING_MODE, CONTRADICTION_MODE])
            .await?;
    let value = |name| values.get(name).and_then(|value| value.as_deref());
    // Take item locks before finding locks, in the same order as Memory edits
    // and forgetting. Reopening must use the revisions committed by those writers.
    let items = sqlx::query_scalar::<_, Uuid>(include_str!("library_state/lock_finding_items.sql"))
        .bind(query.agent_id)
        .fetch_all(&mut *db)
        .await?;
    sqlx::query(include_str!("library_state/reconcile_findings.sql"))
        .bind(query.agent_id)
        .bind(setting::<f64>(SIMILARITY, value(SIMILARITY))?)
        .bind(setting::<i32>(AGING_DAYS, value(AGING_DAYS))?)
        .bind(setting::<String>(AGING_MODE, value(AGING_MODE))? != "off")
        .bind(setting::<String>(CONTRADICTION_MODE, value(CONTRADICTION_MODE))? != "off")
        .bind(items)
        .execute(&mut *db)
        .await?;
    let findings = sqlx::query_as::<_, Finding>(
        "SELECT f.id, f.kind, f.primary_item_id, f.related_item_id, f.primary_revision,
                f.related_revision, f.score, f.threshold, f.proposed_action, f.status,
                f.details, f.detected_at, f.resolved_at
         FROM public.memory_findings f
         JOIN public.memory_items primary_item ON primary_item.id = f.primary_item_id
         LEFT JOIN public.memory_items related_item ON related_item.id = f.related_item_id
         WHERE primary_item.owner_agent_id = $1 AND primary_item.deleted_at IS NULL
           AND f.status = $2
           AND (f.related_item_id IS NULL OR related_item.owner_agent_id = $1)
           AND ($3::uuid IS NULL OR $3 IN (f.primary_item_id, f.related_item_id))
         ORDER BY f.detected_at DESC, f.id
         LIMIT $4",
    )
    .bind(query.agent_id)
    .bind(status)
    .bind(query.item_id)
    .bind(limit)
    .fetch_all(&mut *db)
    .await?;
    db.commit().await?;
    Ok(Json(findings))
}
