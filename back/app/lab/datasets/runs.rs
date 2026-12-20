//! Run summaries omit both the input corpus and the worker's lease.
use super::{access, missing_dataset};
use crate::core::{
    http::{ApiError, AppState, localized},
    user::Actor,
};
use axum::{
    Json, Router,
    extract::{Path, Query, State, rejection::QueryRejection},
    http::{HeaderMap, StatusCode},
    routing::get,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::FromRow;
use uuid::Uuid;

mod publish;
pub(in crate::app::lab) mod analysis;
mod rejudge;
pub(in crate::app::lab) use rejudge::{generation_model, model as binding_model};
mod resume;
pub(in crate::app::lab) mod start;

pub(in crate::app::lab) fn scheduler_routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/evaluation/{mechanism}/datasets/{id}/runs",
            axum::routing::post(start::start),
        )
        .route(
            "/api/evaluation/{mechanism}/runs/{id}/resume",
            axum::routing::post(resume::resume),
        )
        .route(
            "/api/evaluation/{mechanism}/runs/{id}/rejudge",
            axum::routing::post(rejudge::rejudge),
        )
}

/// All ways to queue an evaluation hold the editor grant until the run,
/// its evidence and its scheduler notification can be committed together.
struct Admission<'a> {
    tx: sqlx::Transaction<'static, sqlx::Postgres>,
    mechanism: &'a str,
    headers: &'a HeaderMap,
    user: i32,
}

impl<'a> Admission<'a> {
    async fn begin(
        state: &AppState,
        actor: &Actor,
        headers: &'a HeaderMap,
        mechanism: &'a str,
    ) -> Result<Self, ApiError> {
        let tx = access(state, actor, headers, mechanism, true).await?;
        Ok(Self { tx, mechanism, headers, user: actor.user.id })
    }

    async fn queue(mut self, run: Run) -> Result<Run, ApiError> {
        publish::publish(&mut self.tx, run.id).await?;
        self.tx.commit().await?;
        Ok(run)
    }
}

async fn lock_benchmark(
    db: &mut sqlx::PgConnection,
    mechanism: &str,
    id: Uuid,
) -> Result<Run, ApiError> {
    sqlx::query_as::<_, Run>(concat!(
        "SELECT ", include_str!("run_columns.sql"), " ", include_str!("runs.sql"),
        " AND r.id=$2 AND d.deleted_at IS NULL FOR UPDATE OF r FOR SHARE OF d"
    ))
    .bind(mechanism)
    .bind(id)
    .fetch_optional(db)
    .await?
    .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Benchmark not found"))
}

/// Policy for state-changing requests that do not need the frozen inputs.
/// The owner lock fences retirement and new worker claims until commit.
pub(super) async fn lock_state(
    db: &mut sqlx::PgConnection,
    mechanism: &str,
    id: Uuid,
) -> Result<Option<(String, bool)>, sqlx::Error> {
    sqlx::query_as(concat!(
        "SELECT r.status,r.max_cost IS NOT NULL AND r.candidate_cost+r.judge_cost>=r.max_cost ",
        include_str!("runs.sql"),
        " AND r.id=$2 AND d.deleted_at IS NULL FOR UPDATE OF r FOR SHARE OF d"
    ))
    .bind(mechanism)
    .bind(id)
    .fetch_optional(db)
    .await
}

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/evaluation/{mechanism}/runs/compare", get(super::mcp::compare_http))
        .route(
            "/api/evaluation/{mechanism}/runs/{id}/cancel",
            axum::routing::post(cancel),
        )
        .route("/api/evaluation/{mechanism}/datasets/{id}/runs", get(list))
        .route(
            "/api/evaluation/{mechanism}/runs/{id}",
            get(detail).delete(remove),
        )
}

#[derive(Serialize, FromRow)]
pub(super) struct Run {
    requester_agent_id: Option<i32>,
    requester_work_id: Option<Uuid>,
    requester_action: Option<String>,
    repetitions: i32,
    max_cost: Option<f64>,
    stop_reason: Option<String>,
    phase: String,
    judged_cases: i32,
    candidate_cost: f64,
    judge_cost: f64,
    id: Uuid,
    dataset_id: Uuid,
    llm_id: Option<i32>,
    judge_llm_id: Option<i32>,
    status: String,
    score_version: String,
    llm_snapshot: Value,
    judge_llm_snapshot: Value,
    configuration_snapshot: Value,
    total_cases: i32,
    completed_cases: i32,
    score_percent: Option<f64>,
    structured_score_percent: Option<f64>,
    cost: f64,
    analysis_markdown: Option<String>,
    analysis_llm_snapshot: Value,
    analysis_cost: f64,
    analysis_language: Option<String>,
    #[serde(serialize_with = "crate::core::http::optional_timestamp")]
    analysis_created_at: Option<DateTime<Utc>>,
    error: Option<String>,
    cancel_requested: bool,
    #[serde(serialize_with = "crate::core::http::optional_timestamp")]
    started_at: Option<DateTime<Utc>>,
    #[serde(serialize_with = "crate::core::http::optional_timestamp")]
    finished_at: Option<DateTime<Utc>>,
    #[serde(serialize_with = "crate::core::http::timestamp")]
    created_at: DateTime<Utc>,
}

#[derive(Serialize, FromRow)]
pub(super) struct ResultRow {
    repetition: i32,
    verdict: Option<String>,
    id: Uuid,
    run_id: Uuid,
    case_id: Option<Uuid>,
    case_snapshot: Value,
    actual_output: Option<Value>,
    score_details: Value,
    judge_output: Option<Value>,
    score_percent: Option<f64>,
    structured_score_percent: f64,
    cost: f64,
    duration: f64,
    error: Option<String>,
    #[serde(serialize_with = "crate::core::http::timestamp")]
    created_at: DateTime<Utc>,
}

#[derive(Serialize, FromRow)]
struct Review {
    id: Uuid,
    agent_id: i32,
    work_id: Option<Uuid>,
    result_id: Uuid,
    campaign_id: Uuid,
    assessment: Value,
    score_percent: f64,
    verdict: String,
    #[serde(serialize_with = "crate::core::http::timestamp")]
    created_at: DateTime<Utc>,
}

#[derive(Serialize, FromRow)]
pub(super) struct Campaign {
    id: Uuid,
    sequence: i32,
    status: String,
    configuration: Value,
    #[serde(serialize_with = "crate::core::http::timestamp")]
    created_at: DateTime<Utc>,
    results: Value,
}

#[derive(Serialize)]
struct Detail {
    #[serde(flatten)]
    run: Run,
    results: Vec<ResultRow>,
    campaigns: Vec<Campaign>,
    agent_reviews: Vec<Review>,
}

pub(super) fn missing(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::NOT_FOUND,
        localized(
            headers,
            [
                "This evaluation run does not exist",
                "Cette exécution d’évaluation n’existe pas",
                "此评估运行不存在",
            ],
        ),
    )
}

#[derive(Deserialize)]
struct Filters {
    limit: Option<i64>,
}

async fn list(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path((mechanism, id)): Path<(String, Uuid)>,
    query: Result<Query<Filters>, QueryRejection>,
) -> Result<Json<Vec<Run>>, ApiError> {
    let invalid = || ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid run limit");
    let limit = query.map_err(|_| invalid())?.0.limit.unwrap_or(50);
    if !(1..=500).contains(&limit) {
        return Err(invalid());
    }
    let mut tx = access(&state, &actor, &headers, &mechanism, false).await?;
    super::store::require_dataset(&mut tx, &mechanism, id, &headers).await?;
    let rows = sqlx::query_as::<_, Run>(concat!(
        "SELECT ", include_str!("run_columns.sql"), " ", include_str!("runs.sql"),
        " AND r.dataset_id=$2 ORDER BY r.created_at DESC LIMIT $3"
    ))
    .bind(mechanism)
    .bind(id)
    .bind(limit)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(rows))
}

async fn detail(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path((mechanism, id)): Path<(String, Uuid)>,
) -> Result<Json<Detail>, ApiError> {
    let mut tx = access(&state, &actor, &headers, &mechanism, false).await?;
    let response = read_detail(&mut tx,&mechanism,id,&headers).await?;
    tx.commit().await?;
    Ok(Json(response))
}

async fn read_detail(
    db:&mut sqlx::PgConnection,mechanism:&str,id:Uuid,headers:&HeaderMap,
)->Result<Detail,ApiError>{
    // Only the dedicated Dispatcher history survives retirement in the public API.
    let run = sqlx::query_as::<_, Run>(concat!(
        "SELECT ", include_str!("run_columns.sql"), " ", include_str!("runs.sql"),
        " AND r.id=$2 AND (d.deleted_at IS NULL OR d.mechanism='dispatcher')"
    ))
    .bind(mechanism)
    .bind(id)
    .fetch_optional(&mut *db)
    .await?
    .ok_or_else(|| missing(headers))?;
    let results=sqlx::query_as("SELECT * FROM lab_evaluation_run_cases WHERE run_id=$1 AND deleted_at IS NULL ORDER BY created_at")
        .bind(id).fetch_all(&mut *db).await?;
    let campaigns=sqlx::query_as(
        "SELECT c.id,c.sequence,c.status,c.configuration,c.created_at,
           coalesce(jsonb_agg(jsonb_build_object('id',j.id,'result_id',j.result_id,
               'status',j.status,'verdict',j.verdict,'output',j.output,
               'score_percent',j.score_percent,'cost',j.cost,'duration',j.duration,
               'error',j.error) ORDER BY j.created_at) FILTER(WHERE j.id IS NOT NULL),'[]'::jsonb) AS results
         FROM lab_judgment_campaigns c
         LEFT JOIN lab_judgment_results j ON j.campaign_id=c.id AND j.deleted_at IS NULL
         WHERE c.run_id=$1 AND c.deleted_at IS NULL GROUP BY c.id ORDER BY c.sequence DESC")
        .bind(id).fetch_all(&mut *db).await?;
    let agent_reviews=sqlx::query_as(
        "SELECT a.* FROM lab_agent_reviews a JOIN lab_evaluation_run_cases r ON r.id=a.result_id
         WHERE r.run_id=$1 AND r.deleted_at IS NULL AND a.deleted_at IS NULL ORDER BY a.created_at,a.id")
        .bind(id).fetch_all(&mut *db).await?;
    Ok(Detail {
        run,
        results,
        campaigns,
        agent_reviews,
    })
}

// A run has no application revision. Its row version and those of the
// evidence are compared only for the lifetime of one analysis request.
pub(in crate::app::lab) async fn analysis_version(
    db:&mut sqlx::PgConnection,mechanism:&str,id:Uuid,
)->Result<Option<String>,sqlx::Error>{
    sqlx::query_scalar(
        "SELECT r.xmin::text || ':' || d.xmin::text || ':' ||
            (SELECT md5(coalesce(string_agg(c.id::text || ':' || c.xmin::text, ',' ORDER BY c.id),''))
             FROM public.lab_evaluation_run_cases c WHERE c.run_id=r.id AND c.deleted_at IS NULL)
         FROM public.lab_evaluation_runs r JOIN public.lab_evaluation_datasets d ON d.id=r.dataset_id
         WHERE r.id=$1 AND d.mechanism=$2 AND d.deleted_at IS NULL AND r.deleted_at IS NULL
           AND r.status IN ('completed','partial','failed','cancelled') FOR SHARE OF r,d"
    ).bind(id).bind(mechanism).fetch_optional(db).await
}

async fn remove(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path((mechanism, id)): Path<(String, Uuid)>,
) -> Result<StatusCode, ApiError> {
    let mut tx = access(&state, &actor, &headers, &mechanism, true).await?;
    let (status, _) = lock_state(&mut tx, &mechanism, id)
        .await?
        .ok_or_else(|| missing(&headers))?;
    if !matches!(
        status.as_str(),
        "completed" | "partial" | "failed" | "cancelled"
    ) {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            localized(
                &headers,
                [
                    "Stop the benchmark before deleting it",
                    "Arrêtez le benchmark avant de le supprimer",
                    "请先停止基准测试再删除",
                ],
            ),
        ));
    }
    retire(&mut tx, id, Some(actor.user.id)).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn cancel(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path((mechanism, id)): Path<(String, Uuid)>,
) -> Result<Json<Run>, ApiError> {
    let mut tx = access(&state, &actor, &headers, &mechanism, true).await?;
    let run = cancel_locked(&mut tx, &mechanism, id, Some(actor.user.id), &headers).await?;
    tx.commit().await?;
    Ok(Json(run))
}

pub(super) async fn retire(
    tx: &mut sqlx::PgConnection,
    id: Uuid,
    user: Option<i32>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "WITH retired AS (
             UPDATE lab_evaluation_runs SET deleted_at=now(),deleted_by=$1
             WHERE id=$2 AND deleted_at IS NULL RETURNING id
         )
         UPDATE lab_evaluation_run_cases SET deleted_at=now(),deleted_by=$1
         WHERE run_id IN (SELECT id FROM retired) AND deleted_at IS NULL",
    )
    .bind(user)
    .bind(id)
    .execute(tx)
    .await?;
    Ok(())
}

pub(super) async fn cancel_locked(
    tx: &mut sqlx::PgConnection,
    mechanism: &str,
    id: Uuid,
    user: Option<i32>,
    headers: &HeaderMap,
) -> Result<Run, ApiError> {
    let mut run = sqlx::query_as::<_, Run>(concat!(
        "SELECT ", include_str!("run_columns.sql"), " ", include_str!("runs.sql"),
        " AND r.id=$2 AND (d.deleted_at IS NULL OR d.mechanism='dispatcher') FOR UPDATE OF r"
    ))
    .bind(mechanism)
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| missing(headers))?;
    // A worker that already claimed a run owns its terminal transition.
    // The row lock serializes cancellation with claim and completion.
    if !matches!(
        run.status.as_str(),
        "completed" | "partial" | "failed" | "cancelled"
    ) && (!run.cancel_requested || run.status == "queued")
    {
        (run.status, run.finished_at) = sqlx::query_as(
            "UPDATE lab_evaluation_runs SET cancel_requested=true,
             status=CASE WHEN status='queued' THEN 'cancelled' ELSE status END,
             finished_at=CASE WHEN status='queued' THEN clock_timestamp() ELSE finished_at END,
             updated_at=now(), updated_by=$2 WHERE id=$1 RETURNING status,finished_at",
        )
        .bind(id)
        .bind(user)
        .fetch_one(&mut *tx)
        .await?;
        run.cancel_requested = true;
        if run.status == "running" {
            publish::publish(tx, id).await?;
        }
    }
    Ok(run)
}
