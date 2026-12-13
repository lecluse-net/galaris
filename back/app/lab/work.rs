//! The Lab registers a Work identity and reads the current canonical values.
use crate::core::{
    authorize,
    http::{ApiError, AppState, localized},
    user::{Actor, lock_account_sharing},
};
use axum::{
    Json, Router,
    extract::{Path, Query, State, rejection::QueryRejection},
    http::{HeaderMap, StatusCode},
    routing::{delete, get},
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, Postgres, Transaction};
use uuid::Uuid;

pub(super) mod analysis;

const READ: &[&str] = &["EVALUATION_ACCESS", "EVALUATION_EDIT"];
const EDIT: &[&str] = &["EVALUATION_EDIT"];

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/evaluation/candidates", get(candidates))
        .route(
            "/api/evaluation/dispatcher/candidates",
            get(dispatcher_candidates),
        )
        .route("/api/evaluation/work/{id}/diagnoses", get(diagnoses))
        .route("/api/evaluation/work", get(list).post(add))
        .route("/api/evaluation/work/{id}", delete(remove))
}

#[derive(Serialize, FromRow)]
pub(super) struct Summary {
    work_id: Uuid,
    revision: i32,
    label: String,
    objective: Option<String>,
    status: String,
    paused: bool,
    effort: String,
    forced_route: Option<String>,
    forced_effort: Option<String>,
    feedback: Option<String>,
    last_error: Option<String>,
    cost: f64,
    attempt_count: i32,
    agent_id: Option<i32>,
    agent_name: Option<String>,
    agent_code: Option<String>,
    driver: Option<String>,
    #[serde(serialize_with = "crate::core::http::timestamp")]
    created_at: DateTime<Utc>,
    #[serde(serialize_with = "crate::core::http::optional_timestamp")]
    updated_at: Option<DateTime<Utc>>,
}

#[derive(Serialize)]
struct Reference {
    work_id: Uuid,
    work: Option<Summary>,
}

async fn edit_scope(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
) -> Result<(Transaction<'static, Postgres>, Option<i32>), ApiError> {
    let mut tx = state.pool.begin().await?;
    lock_account_sharing(&mut tx).await?;
    actor.lock_grant(&mut tx, headers, EDIT).await?;
    let global =
        authorize::lock_any(&mut tx, actor.user.id, actor.role_id, &["AGENT_MANAGE_ALL"]).await?;
    Ok((tx, (!global).then_some(actor.user.id)))
}

pub(super) async fn read_scope(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    privileges: &[&str],
) -> Result<(Transaction<'static, Postgres>, Option<i32>), ApiError> {
    let mut tx = state
        .pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .await?;
    if !authorize::check_any_in(&mut *tx, actor, privileges).await? {
        return Err(authorize::missing_privileges(headers, privileges));
    }
    let global = authorize::check_any_in(&mut *tx, actor, &["AGENT_MANAGE_ALL"]).await?;
    Ok((tx, (!global).then_some(actor.user.id)))
}

#[derive(Deserialize)]
pub(super) struct Filters {
    search: Option<String>,
    limit: Option<i64>,
}

pub(super) fn candidate_filters(
    query: Result<Query<Filters>, QueryRejection>,
) -> Result<(i64, String), ApiError> {
    let invalid = || {
        ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid candidate filters",
        )
    };
    let Query(query) = query.map_err(|_| invalid())?;
    let limit = query.limit.unwrap_or(50);
    let search = query.search.unwrap_or_default();
    if !(1..=500).contains(&limit) || search.chars().count() > 300 || search.contains('\0') {
        return Err(invalid());
    }
    Ok((limit, format!("%{}%", search.trim())))
}

#[derive(Serialize, FromRow)]
struct DispatcherCandidate {
    work_id: Uuid,
    revision: i32,
    label: String,
    objective: Option<String>,
    status: String,
    agent_name: Option<String>,
    driver: Option<String>,
    #[serde(serialize_with = "crate::core::http::optional_timestamp")]
    created_at: Option<DateTime<Utc>>,
}

async fn dispatcher_candidates(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    query: Result<Query<Filters>, QueryRejection>,
) -> Result<Json<Vec<DispatcherCandidate>>, ApiError> {
    let (limit, pattern) = candidate_filters(query)?;
    let codes = super::privileges::read_privileges("dispatcher").expect("known mechanism");
    let (mut tx, owner) = read_scope(&state, &actor, &headers, &codes).await?;
    // Dispatch evidence is required even for work already registered in the Lab.
    let rows = sqlx::query_as(concat!(
        "SELECT work_id, coalesce(nullif(revision, 0), 1) AS revision,
                label, objective, status, agent_name, driver, created_at FROM (",
        include_str!("work.sql"),
        " AND w.dispatch_result IS NOT NULL
          AND (w.label ILIKE $2 OR w.objective ILIKE $2)
        ) candidates ORDER BY updated_at DESC NULLS LAST, created_at DESC LIMIT $3"
    ))
    .bind(owner)
    .bind(pattern)
    .bind(limit)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(rows))
}

async fn candidates(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    query: Result<Query<Filters>, QueryRejection>,
) -> Result<Json<Vec<Summary>>, ApiError> {
    let (limit, pattern) = candidate_filters(query)?;
    let (mut tx, owner) = read_scope(&state, &actor, &headers, READ).await?;
    let rows = sqlx::query_as(concat!(
        include_str!("work.sql"),
        " AND NOT EXISTS(SELECT FROM lab_work_items l WHERE l.work_id=w.id)
          AND (w.label ILIKE $2 OR w.objective ILIKE $2 OR w.id::text ILIKE $2)
          ORDER BY w.updated_at DESC,w.id DESC LIMIT $3"
    ))
    .bind(owner)
    .bind(pattern)
    .bind(limit)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(rows))
}

async fn list(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Vec<Reference>>, ApiError> {
    let (mut tx, owner) = read_scope(&state, &actor, &headers, READ).await?;
    // The global reference list keeps a null placeholder for unavailable work.
    let rows=sqlx::query(concat!("WITH visible AS (",include_str!("work.sql"),
        ") SELECT l.work_id AS reference,v.* FROM lab_work_items l LEFT JOIN visible v USING(work_id)
           ORDER BY coalesce(v.updated_at,v.created_at) DESC NULLS LAST,l.work_id"))
        .bind(owner).fetch_all(&mut *tx).await?;
    tx.commit().await?;
    use sqlx::Row;
    let refs = rows
        .iter()
        .map(|row| {
            let visible: Option<Uuid> = row.try_get("work_id")?;
            Ok(Reference {
                work_id: row.try_get("reference")?,
                work: visible.map(|_| Summary::from_row(row)).transpose()?,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;
    Ok(Json(refs))
}

#[derive(Deserialize)]
struct Add {
    work_id: Uuid,
}

fn missing(headers: &HeaderMap, reference: bool) -> ApiError {
    let labels = if reference {
        [
            "This work item is not registered in the AI Lab",
            "Ce travail n’est pas enregistré dans le Lab IA",
            "此工作未在实验室中注册",
        ]
    } else {
        ["Work not found", "Travail introuvable", "找不到工作"]
    };
    ApiError::new(StatusCode::NOT_FOUND, localized(headers, labels))
}

async fn add(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Json(data): Json<Add>,
) -> Result<(StatusCode, Json<Reference>), ApiError> {
    let (mut tx, owner) = edit_scope(&state, &actor, &headers).await?;
    let work = sqlx::query_as::<_, Summary>(concat!(
        include_str!("work.sql"),
        " AND w.id=$2 AND ($1 IS NULL OR EXISTS(
           SELECT 1 FROM agents owner WHERE owner.id=w.agent_id AND owner.user_id=$1
           AND owner.deleted_at IS NULL FOR SHARE)) FOR SHARE OF w"
    ))
    .bind(owner)
    .bind(data.work_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| missing(&headers, false))?;
    sqlx::query("INSERT INTO lab_work_items(work_id) VALUES($1) ON CONFLICT(work_id) DO NOTHING")
        .bind(data.work_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok((
        StatusCode::CREATED,
        Json(Reference {
            work_id: data.work_id,
            work: Some(work),
        }),
    ))
}

async fn remove(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, ApiError> {
    let (mut tx, owner) = edit_scope(&state, &actor, &headers).await?;
    let removed = sqlx::query(concat!(
        "DELETE FROM lab_work_items WHERE work_id IN (SELECT work_id FROM (",
        include_str!("work.sql"),
        " AND w.id=$2 AND ($1 IS NULL OR EXISTS(
           SELECT 1 FROM agents owner WHERE owner.id=w.agent_id AND owner.user_id=$1
           AND owner.deleted_at IS NULL FOR SHARE)) FOR SHARE OF w) v)"
    ))
    .bind(owner)
    .bind(id)
    .execute(&mut *tx)
    .await?;
    if removed.rows_affected() == 0 {
        return Err(missing(&headers, true));
    }
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize, Serialize)]
struct Content {
    verdict: String,
    confidence: f64,
    summary: String,
    goal_assessment: String,
    observed_outcome: String,
    #[serde(default)]
    strengths: Vec<String>,
    #[serde(default)]
    findings: Vec<Finding>,
    #[serde(default)]
    root_causes: Vec<Cause>,
    #[serde(default)]
    recommendations: Vec<Recommendation>,
    #[serde(default)]
    missing_evidence: Vec<String>,
    #[serde(default)]
    next_questions: Vec<String>,
}

#[derive(Deserialize, Serialize)]
struct Finding {
    title: String,
    severity: String,
    observation: String,
    impact: String,
    #[serde(default)]
    evidence: Vec<String>,
}

#[derive(Deserialize, Serialize)]
struct Cause {
    cause: String,
    confidence: f64,
    #[serde(default)]
    evidence: Vec<String>,
}

#[derive(Deserialize, Serialize)]
struct Recommendation {
    scope: String,
    priority: String,
    action: String,
    rationale: String,
    expected_impact: String,
    where_to_change: String,
    #[serde(default)]
    evidence: Vec<String>,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct Evidence {
    work_count: i64,
    attempt_count: i64,
    llm_call_count: i64,
    tool_call_count: i64,
    process_run_count: i64,
    has_agent_configuration: bool,
    has_final_result: bool,
    truncated: bool,
}

#[derive(Serialize, FromRow)]
pub(super) struct Diagnosis {
    id: Uuid,
    work_id: Uuid,
    work_revision: i32,
    language: String,
    prompt_version: String,
    model: String,
    #[serde(flatten)]
    #[sqlx(json)]
    content: Content,
    #[sqlx(json)]
    evidence: Evidence,
    duration: f64,
    cost: f64,
    #[serde(serialize_with = "crate::core::http::timestamp")]
    created_at: DateTime<Utc>,
    created_by: Option<i32>,
}

async fn diagnoses(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    query: Result<Query<Filters>, QueryRejection>,
) -> Result<Json<Vec<Diagnosis>>, ApiError> {
    let invalid = || ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid diagnosis limit");
    let Query(query) = query.map_err(|_| invalid())?;
    let limit = query.limit.unwrap_or(50);
    if !(1..=500).contains(&limit) {
        return Err(invalid());
    }
    let (mut tx, owner) = read_scope(&state, &actor, &headers, READ).await?;
    let selected: bool = sqlx::query_scalar(concat!(
        "SELECT EXISTS(SELECT FROM lab_work_items WHERE work_id=v.work_id) FROM (",
        include_str!("work.sql"),
        " AND w.id=$2) v"
    ))
    .bind(owner)
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| missing(&headers, false))?;
    if !selected {
        return Err(missing(&headers, true));
    }
    let rows = sqlx::query_as(
        "SELECT id,work_id,work_revision,language,prompt_version,model,
        content,evidence_coverage AS evidence,duration,cost,created_at,created_by
        FROM lab_work_diagnoses WHERE work_id=$1 AND deleted_at IS NULL
        ORDER BY created_at DESC,id DESC LIMIT $2",
    )
    .bind(id)
    .bind(limit)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(rows))
}

/// Lab holds a reference to Work. Every proposed, executed or replayed
/// disclosure uses the current source, scoped to the approving manager.
pub(super) async fn agent_source(
    tx: &mut Transaction<'_, Postgres>,
    manager: i32,
    id: Uuid,
    page: Option<&serde_json::Value>,
) -> Result<serde_json::Value, crate::app::harness::contracts::InferenceError> {
    use crate::app::harness::contracts::InferenceError;
    use serde_json::json;
    let storage = |_: sqlx::Error| InferenceError::Storage;
    let global = authorize::lock_any(tx, manager, None, &["AGENT_MANAGE_ALL"])
        .await
        .map_err(storage)?;
    let work = sqlx::query_as::<_, Summary>(concat!(
        include_str!("work.sql"),
        " AND w.id=$2 AND ($1 IS NULL OR EXISTS(
           SELECT 1 FROM agents owner WHERE owner.id=w.agent_id AND owner.user_id=$1
           AND owner.deleted_at IS NULL FOR SHARE)) FOR UPDATE OF w"
    ))
    .bind((!global).then_some(manager))
    .bind(id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(storage)?
    .ok_or(InferenceError::Forbidden)?;
    let Some(page) = page else {
        return Ok(json!({"work_id":id,"work_uri":format!("galaris://work/{id}"),"work":work}));
    };
    let page = super::datasets::mcp::Page::parse(page)?;
    let rows=sqlx::query_as::<_,Diagnosis>(
        "SELECT id,work_id,work_revision,language,prompt_version,model,
         content,evidence_coverage AS evidence,duration,cost,created_at,created_by
         FROM lab_work_diagnoses WHERE work_id=$1 AND deleted_at IS NULL ORDER BY created_at,id LIMIT $2 OFFSET $3 FOR SHARE")
        .bind(id).bind(page.limit+1).bind(page.offset).fetch_all(&mut **tx).await.map_err(storage)?;
    let next = (rows.len() > page.limit as usize).then_some(page.offset + page.limit);
    Ok(
        json!({"items":rows.into_iter().take(page.limit as usize).collect::<Vec<_>>(),"next_offset":next}),
    )
}
