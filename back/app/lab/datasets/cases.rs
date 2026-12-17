use super::{access, missing_dataset};
use crate::core::{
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
use serde_json::Value;
use sqlx::FromRow;
use uuid::Uuid;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/evaluation/{mechanism}/cases/{id}/restore-source",
            post(super::restore::restore),
        )
        .route(
            "/api/evaluation/{mechanism}/datasets/{id}/cases",
            get(list).post(super::create::case),
        )
        .route(
            "/api/evaluation/{mechanism}/cases/{id}",
            delete(remove).patch(super::case_edit::update),
        )
        .route(
            "/api/evaluation/{mechanism}/cases/{id}/duplicate",
            post(duplicate),
        )
}

#[derive(Serialize, FromRow)]
pub(in crate::app::lab) struct Case {
    id: Uuid,
    pub(super) revision: i32,
    dataset_id: Uuid,
    derived_from_case_id: Option<Uuid>,
    source_work_id: Option<Uuid>,
    source_work_revision: Option<i32>,
    name: String,
    enabled: bool,
    readiness: String,
    categories: Value,
    input_data: Value,
    expected_output: Value,
    reference: Value,
    source_capture: Value,
    #[serde(serialize_with = "crate::core::http::timestamp")]
    created_at: DateTime<Utc>,
    #[serde(serialize_with = "crate::core::http::optional_timestamp")]
    updated_at: Option<DateTime<Utc>>,
}

pub(in crate::app::lab) fn missing(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::NOT_FOUND,
        localized(
            headers,
            [
                "This evaluation case does not exist",
                "Ce cas d’évaluation n’existe pas",
                "此评估案例不存在",
            ],
        ),
    )
}

async fn list(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path((mechanism, id)): Path<(String, Uuid)>,
) -> Result<Json<Vec<Case>>, ApiError> {
    let mut tx = access(&state, &actor, &headers, &mechanism, false).await?;
    sqlx::query("SELECT id FROM lab_evaluation_datasets WHERE id=$1 AND mechanism=$2 AND deleted_at IS NULL")
        .bind(id).bind(mechanism).fetch_optional(&mut *tx).await?.ok_or_else(||missing_dataset(&headers))?;
    let rows=sqlx::query_as::<_,Case>(
        "SELECT * FROM lab_evaluation_cases WHERE dataset_id=$1 AND deleted_at IS NULL ORDER BY created_at DESC")
        .bind(id).fetch_all(&mut *tx).await?;
    tx.commit().await?;
    Ok(Json(rows))
}

// Lock the dataset before the case, in the same order as dataset retirement.
pub(in crate::app::lab) async fn lock_dataset(
    db: &mut sqlx::PgConnection,
    mechanism: &str,
    id: Uuid,
    headers: &HeaderMap,
) -> Result<Uuid, ApiError> {
    sqlx::query_scalar(
        "SELECT d.id FROM lab_evaluation_datasets d JOIN lab_evaluation_cases c ON c.dataset_id=d.id
         WHERE d.mechanism=$1 AND d.deleted_at IS NULL AND c.id=$2 AND c.deleted_at IS NULL
         FOR SHARE OF d")
        .bind(mechanism).bind(id).fetch_optional(db).await?.ok_or_else(||missing(headers))
}

async fn duplicate(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path((mechanism, id)): Path<(String, Uuid)>,
) -> Result<(StatusCode, Json<Case>), ApiError> {
    let mut tx = access(&state, &actor, &headers, &mechanism, true).await?;
    let dataset = lock_dataset(&mut tx, &mechanism, id, &headers).await?;
    let row=sqlx::query_as::<_,Case>(
        "INSERT INTO lab_evaluation_cases(id,dataset_id,derived_from_case_id,source_work_id,
             source_work_revision,name,enabled,readiness,categories,input_data,expected_output,
             reference,source_capture,created_by)
         SELECT gen_random_uuid(),dataset_id,id,source_work_id,source_work_revision,
             left(name,393) || ' — copy',enabled,readiness,categories,
             jsonb_build_object('context','{}'::jsonb)::jsonb || input_data,
             CASE WHEN $4='dispatcher' THEN
                 jsonb_build_object('reasoning','','language','en','organization',NULL,'clarification_questions','[]'::jsonb) || expected_output
                 ELSE expected_output END,
             reference,source_capture,$3
         FROM lab_evaluation_cases WHERE id=$1 AND dataset_id=$2 AND deleted_at IS NULL
         FOR SHARE RETURNING *")
        .bind(id).bind(dataset).bind(actor.user.id).bind(&mechanism)
        .fetch_optional(&mut *tx).await?.ok_or_else(||missing(&headers))?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(row)))
}

async fn remove(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path((mechanism, id)): Path<(String, Uuid)>,
) -> Result<StatusCode, ApiError> {
    let mut tx = access(&state, &actor, &headers, &mechanism, true).await?;
    let dataset = lock_dataset(&mut tx, &mechanism, id, &headers).await?;
    sqlx::query(
        "UPDATE lab_evaluation_cases SET deleted_at=now(),deleted_by=$1,revision=revision+1
         WHERE id=$2 AND dataset_id=$3 AND deleted_at IS NULL RETURNING id",
    )
    .bind(actor.user.id)
    .bind(id)
    .bind(dataset)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| missing(&headers))?;
    crate::core::events::Fact::LabCaseRemoved.commit(tx).await?;
    Ok(StatusCode::NO_CONTENT)
}
