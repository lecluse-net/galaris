//! Dataset metadata and aggregate counts, without reading case payloads.
use crate::core::authorize::ActorGrants as _;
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
pub(super) mod store;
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

pub(super) fn permissions(mechanism: &str) -> Result<[&'static str; 2], ApiError> {
    read_privileges(mechanism)
        .filter(|_| !mechanism.starts_with("task_"))
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "Invalid evaluation mechanism",
            )
        })
}

pub(super) async fn access(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    mechanism: &str,
    edit: bool,
) -> Result<Transaction<'static, Postgres>, ApiError> {
    let codes = permissions(mechanism)?;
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
    let mut datasets = sqlx::query_as::<_, Dataset>(concat!(
        include_str!("datasets/datasets.sql"),
        " ORDER BY d.updated_at DESC NULLS LAST,d.created_at DESC"
    ))
    .bind(&mechanism)
    .bind(None::<Uuid>)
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
    store::lock_dataset(&mut tx, &mechanism, id, false)
        .await?
        .ok_or_else(|| missing_dataset(&headers))?;
    if store::has_active_runs(&mut tx, id).await? {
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
    store::retire_dataset(&mut tx, id, Some(actor.user.id)).await?;
    tx.commit().await?;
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
