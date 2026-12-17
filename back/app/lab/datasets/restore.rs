//! Restore the recorded evidence without rereading the original source.
use super::{
    access,
    cases::{Case, lock_dataset, missing},
    commands::restore::{Prepared, Purpose, prepare_case},
    create::invalid,
};
use crate::core::{
    http::{ApiError, AppState, localized},
    user::Actor,
};
use axum::{
    Json,
    body::Bytes,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use serde_json::{Map, Value, json};
use uuid::Uuid;

pub(super) async fn restore(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path((mechanism, id)): Path<(String, String)>,
    body: Bytes,
) -> Result<Response, ApiError> {
    let mut tx = access(&state, &actor, &headers, &mechanism, true).await?;
    let id = Uuid::parse_str(&id).map_err(|_| invalid())?;
    let mut request = if body.is_empty() {
        Map::new()
    } else {
        serde_json::from_slice::<Option<Map<String, Value>>>(&body)
            .map_err(|_| invalid())?
            .unwrap_or_default()
    };
    let confirmation = request.remove("confirmation_token").unwrap_or(Value::Null);
    if !request.is_empty()
        || (!confirmation.is_null()
            && confirmation
                .as_str()
                .is_none_or(|s| s.chars().count() != 64))
    {
        return Err(invalid());
    }

    // The HTTP contract has no caller-supplied case revision. Serialize edits
    // and bind confirmation to the locked dataset revision and capture.
    let dataset = lock_dataset(&mut tx, &mechanism, id, &headers).await?;
    let (version, name, parameters, config, mut capture): (i32, String, Value, Value, Value) =
        sqlx::query_as(
            "SELECT d.revision,d.name,d.parameters,d.configuration,c.source_capture
             FROM lab_evaluation_cases c JOIN lab_evaluation_datasets d ON d.id=c.dataset_id
             WHERE c.id=$1 AND c.dataset_id=$2 AND c.deleted_at IS NULL FOR UPDATE OF c",
        )
        .bind(id)
        .bind(dataset)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| missing(&headers))?;
    if capture.as_object().is_none_or(|v| v.is_empty()) {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            localized(
                &headers,
                [
                    "This case has no original capture to restore",
                    "Ce cas ne possède aucune capture originale à restaurer",
                    "此案例没有可恢复的原始记录",
                ],
            ),
        ));
    }
    let prepared = prepare_case(
        &mut tx,
        &mechanism,
        (dataset, version, name, parameters, config),
        &mut capture,
        &confirmation,
        Purpose::Restore,
    )
    .await
    .map_err(|_| invalid())?;
    let (input, output, readiness) = match prepared {
        Prepared::Confirmation(detail) => {
            tx.rollback().await?;
            return Ok((StatusCode::CONFLICT, Json(json!({"detail":detail}))).into_response());
        }
        Prepared::Case {
            input,
            output,
            readiness,
        } => (input, output, readiness),
    };
    let reference = capture
        .get("llm")
        .filter(|v| v.is_object())
        .cloned()
        .unwrap_or(json!({}));
    let restored = sqlx::query_as::<_, Case>(
        "WITH changed AS (
             UPDATE lab_evaluation_cases SET input_data=$2,expected_output=$3,reference=$4,
                source_capture=$5,readiness=$6,revision=revision+1,updated_by=$7,updated_at=now()
             WHERE id=$1 AND dataset_id=$8 AND deleted_at IS NULL
               AND (input_data,expected_output,reference,source_capture,readiness)
                   IS DISTINCT FROM ($2,$3,$4,$5,$6)
             RETURNING *
         )
         SELECT * FROM changed UNION ALL
         SELECT * FROM lab_evaluation_cases WHERE id=$1 AND dataset_id=$8
             AND deleted_at IS NULL AND NOT EXISTS (SELECT FROM changed)",
    )
    .bind(id)
    .bind(input)
    .bind(output)
    .bind(reference)
    .bind(capture)
    .bind(readiness)
    .bind(actor.user.id)
    .bind(dataset)
    .fetch_one(&mut *tx)
    .await?;
    crate::core::events::Fact::LabDatasetRestored.commit(tx).await?;
    Ok(Json(restored).into_response())
}

#[cfg(test)]
mod tests;
