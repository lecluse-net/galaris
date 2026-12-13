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
use sqlx::Acquire;
use uuid::Uuid;

use crate::core::{
    http::{ApiError, AppState, localized},
    params,
    user::Actor,
};

use super::{
    item_router::authorize_agent,
    privileges::READ,
    router::{require_agent_scope, require_read},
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

    // Keep authorization locks if model resolution fails. Exact file matches
    // do not require a vector model or any external provider request.
    let mut lookup = db.begin().await?;
    let (key, reason) = match crate::app::llm::configured_embeddings::current(&mut lookup).await {
        Ok(model) => {
            lookup.commit().await?;
            match model {
                Some(model) => (Some(model.key()), None),
                None => (None, Some("embedding_not_configured")),
            }
        }
        Err(_) => {
            lookup.rollback().await?;
            (None, Some("embedding_unavailable"))
        }
    };
    let (total, pairs) = sqlx::query_as::<_, (i64, Value)>(include_str!("library_state/duplicates.sql"))
        .bind(query.agent_id)
        .bind(key)
        .bind(threshold)
        .bind(query.limit.unwrap_or(100))
        .fetch_one(&mut *db)
        .await?;
    db.commit().await?;
    let shown = pairs.as_array().ok_or_else(ApiError::internal)?.len();
    Ok(Json(json!({
        "threshold": threshold,
        "total_pairs": total,
        "has_more": total > shown as i64,
        "pairs": pairs,
        "degraded": reason.is_some(),
        "degradation_reason": reason,
    })))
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
    // Both counters use the same snapshot. Expiry takes precedence over
    // inactivity, and zero days disables only the inactivity criterion.
    let now = Utc::now();
    let cutoff = (days > 0).then(|| now - chrono::Duration::days(i64::from(days)));
    let (expired, inactive, oldest) = sqlx::query_as::<_, (i64, i64, Option<DateTime<Utc>>)>(
        "SELECT count(*) FILTER (WHERE valid_until <= $1),
                count(*) FILTER (WHERE valid_until IS NULL OR valid_until > $1),
                min(activity_at)
         FROM public.memory_items
         WHERE deleted_at IS NULL AND node_kind = 'memory' AND NOT source_managed
           AND (valid_until <= $1 OR activity_at <= $2)",
    )
    .bind(now)
    .bind(cutoff)
    .fetch_one(&mut *db)
    .await?;
    db.commit().await?;
    Ok(Json(json!({
        "days": days,
        "inactivity_enabled": days > 0,
        "inactive_count": inactive,
        "expired_count": expired,
        "total_candidates": expired + inactive,
        "oldest_activity_at": oldest,
    })))
}

#[derive(sqlx::FromRow)]
struct Sweep {
    status: Option<String>,
    trigger: Option<String>,
    created_at: Option<DateTime<Utc>>,
    scheduled_at: Option<DateTime<Utc>>,
    completed_at: Option<DateTime<Utc>>,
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
    let sweep = sqlx::query_as::<_, Sweep>(
        "WITH sweeps AS (
             SELECT status, nullif(payload->>'trigger', '') AS trigger, created_at, updated_at,
                    idempotency_key LIKE 'link_reconcile_global:scheduled:%' AS scheduled
             FROM public.memory_automation_jobs
             WHERE kind = 'link_reconcile' AND idempotency_key LIKE 'link_reconcile_global:%'
         ), dates AS (
             SELECT max(created_at) FILTER (WHERE scheduled) AS scheduled_at,
                    max(updated_at) FILTER (WHERE status = 'success') AS completed_at
             FROM sweeps
         )
         SELECT * FROM dates LEFT JOIN (
             SELECT status, trigger, created_at FROM sweeps ORDER BY created_at DESC LIMIT 1
         ) latest ON true",
    )
    .fetch_one(&mut *db)
    .await?;
    db.commit().await?;
    let scheduled = matches!(mode.as_str(), "scheduled" | "after_dream_and_scheduled");
    let next = scheduled.then(|| {
        let now = Utc::now();
        sweep.scheduled_at.map_or(now, |last| (last + chrono::Duration::hours(hours)).max(now))
    });
    Ok(Json(json!({
        "trigger_mode": mode,
        "after_dream_enabled": matches!(mode.as_str(), "after_dream" | "after_dream_and_scheduled"),
        "scheduled_enabled": scheduled,
        "interval_hours": hours,
        "idle_only": true,
        "latest_job_status": sweep.status,
        "latest_job_trigger": sweep.trigger,
        "latest_job_created_at": sweep.created_at,
        "last_completed_at": sweep.completed_at,
        "next_scheduled_at": next,
        "job_pending": matches!(sweep.status.as_deref(), Some("pending" | "running")),
    })))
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
pub(super) struct Finding {
    pub(super) id: Uuid,
    pub(super) kind: String,
    primary_item_id: Uuid,
    related_item_id: Option<Uuid>,
    pub(super) primary_revision: i32,
    pub(super) related_revision: Option<i32>,
    score: Option<f64>,
    pub(super) threshold: f64,
    proposed_action: String,
    pub(super) status: String,
    pub(super) details: Value,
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
