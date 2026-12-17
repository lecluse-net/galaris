//! Dataset metadata and aggregate counts, without reading case payloads.
use super::privileges::read_privileges;
use crate::core::{
    authorize,
    http::{ApiError, AppState, localized},
    user::Actor,
};
use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    routing::{delete, get, post},
};
use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::{Value, json};
use sqlx::{FromRow, Postgres, Transaction};
use uuid::Uuid;

pub(super) mod case_edit;
pub(super) mod from_work;
mod restore;
pub(super) mod preview;
pub(super) mod cases;
pub(super) mod mcp;
pub(super) mod commands;
pub(super) mod content;
mod configuration;
mod create;
mod edit;
mod reviews;
pub(super) mod runs;
pub(super) mod synthetic;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .merge(from_work::routes())
        .merge(cases::routes())
        .merge(runs::routes())
        .merge(reviews::routes())
        .merge(edit::routes())
        .route(
            "/api/evaluation/{mechanism}/datasets/{id}/preview",
            post(preview::http::handle),
        )
        .route(
            "/api/evaluation/executor-prompts/defaults",
            get(create::executor_prompts),
        )
        .route(
            "/api/evaluation/{mechanism}/datasets",
            get(list).post(create::dataset),
        )
        .route(
            "/api/evaluation/{mechanism}/prompt-default",
            get(prompt_default),
        )
        .route(
            "/api/evaluation/{mechanism}/datasets/{id}",
            delete(remove).patch(edit::update),
        )
}

#[derive(Serialize, FromRow)]
struct Dataset {
    id: Uuid,
    revision: i32,
    mechanism: String,
    purpose: String,
    name: String,
    description: String,
    prompt_suffix: Option<String>,
    configuration: Value,
    parameters: Value,
    case_count: i64,
    ready_case_count: i64,
    #[serde(serialize_with = "crate::core::http::timestamp")]
    created_at: DateTime<Utc>,
    #[serde(serialize_with = "crate::core::http::optional_timestamp")]
    updated_at: Option<DateTime<Utc>>,
}

pub(super) async fn access(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    mechanism: &str,
    edit: bool,
) -> Result<Transaction<'static, Postgres>, ApiError> {
    let codes = read_privileges(mechanism)
        .filter(|_| !mechanism.starts_with("task_"))
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "Invalid evaluation mechanism",
            )
        })?;
    if edit {
        let mut tx = state.pool.begin().await?;
        actor.lock_grant(&mut tx, headers, &codes[1..]).await?;
        return Ok(tx);
    }
    let mut tx = state
        .pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .await?;
    if !authorize::check_any_in(&mut *tx, actor, &codes).await? {
        return Err(authorize::missing_privileges(headers, &codes));
    }
    Ok(tx)
}

async fn list(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(mechanism): Path<String>,
) -> Result<Json<Vec<Dataset>>, ApiError> {
    let mut tx = access(&state, &actor, &headers, &mechanism, false).await?;
    let mut datasets = sqlx::query_as::<_, Dataset>(
        "SELECT d.id,d.revision,d.mechanism,d.purpose,d.name,d.description,
                CASE WHEN d.mechanism <> 'dispatcher' THEN d.prompt_suffix END AS prompt_suffix,
                d.configuration,d.parameters,d.created_at,d.updated_at,
                count(c.id) AS case_count,
                count(c.id) FILTER(WHERE c.enabled AND c.readiness='ready') AS ready_case_count
         FROM lab_evaluation_datasets d
         LEFT JOIN lab_evaluation_cases c ON c.dataset_id=d.id AND c.deleted_at IS NULL
         WHERE d.mechanism=$1 AND d.deleted_at IS NULL
         GROUP BY d.id ORDER BY d.updated_at DESC NULLS LAST,d.created_at DESC",
    )
    .bind(&mechanism)
    .fetch_all(&mut *tx)
    .await?;
    // Only legacy rows missing their frozen configuration follow live settings.
    let mut fallback = None;
    for dataset in &mut datasets {
        configuration::resolve(
            &mut tx,
            &mechanism,
            &mut dataset.configuration,
            &mut fallback,
        )
        .await?;
    }
    tx.commit().await?;
    Ok(Json(datasets))
}

async fn prompt_default(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(mechanism): Path<String>,
) -> Result<Json<Value>, ApiError> {
    if !matches!(mechanism.as_str(), "planner" | "memory_extraction") {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "Not Found"));
    }
    let mut tx = access(&state, &actor, &headers, &mechanism, false).await?;
    let configuration = configuration::defaults(&mut tx, &mechanism).await?;
    tx.commit().await?;
    Ok(Json(json!({"configuration":configuration})))
}

async fn remove(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path((mechanism, id)): Path<(String, Uuid)>,
) -> Result<StatusCode, ApiError> {
    let mut tx = access(&state, &actor, &headers, &mechanism, true).await?;
    // Admission, resume and rejudgment hold FOR SHARE on this dataset.
    // A separate statement after the lock sees any newly committed run.
    sqlx::query(
        "SELECT id FROM lab_evaluation_datasets
         WHERE id=$1 AND mechanism=$2 AND deleted_at IS NULL FOR UPDATE",
    )
    .bind(id)
    .bind(mechanism)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| missing_dataset(&headers))?;
    let active: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM lab_evaluation_runs WHERE dataset_id=$1
         AND deleted_at IS NULL AND status IN ('queued','running'))",
    )
    .bind(id)
    .fetch_one(&mut *tx)
    .await?;
    if active {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            localized(
                &headers,
                [
                    "Wait for queued or running evaluations to finish before deleting this dataset.",
                    "Attendez la fin des évaluations en attente ou en cours avant de supprimer ce jeu de données.",
                    "请等待排队中或正在运行的评估完成后再删除此数据集。",
                ],
            ),
        ));
    }
    sqlx::query(
        "UPDATE lab_evaluation_datasets SET deleted_at=now(),deleted_by=$1,revision=revision+1
         WHERE id=$2",
    )
    .bind(actor.user.id)
    .bind(id)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "UPDATE lab_evaluation_cases SET deleted_at=now(),deleted_by=$1,revision=revision+1
         WHERE dataset_id=$2 AND deleted_at IS NULL",
    )
    .bind(actor.user.id)
    .bind(id)
    .execute(&mut *tx)
    .await?;
    crate::core::events::Fact::LabDatasetDeleted.commit(tx).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) fn missing_dataset(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::NOT_FOUND,
        localized(
            headers,
            [
                "This evaluation dataset does not exist",
                "Ce jeu d’évaluation n’existe pas",
                "此评估数据集不存在",
            ],
        ),
    )
}
