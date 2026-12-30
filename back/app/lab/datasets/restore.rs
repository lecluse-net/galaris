//! Restore the recorded evidence without rereading the original source.
use super::{
    access,
    cases::{lock_dataset, missing},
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
    let (target, mut capture) = super::store::imports::lock_capture(
        &mut tx, id, &mechanism, Some(dataset), None,
    )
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
        target,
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
    let restored = super::store::CasePatch {
        input: Some(input),
        output: Some(output),
        readiness: Some(readiness),
        capture: Some(capture),
        ..Default::default()
    }
    .save(&mut tx, id, Some(actor.user.id))
    .await?;
    crate::core::events::Fact::LabDatasetRestored.commit(tx).await?;
    Ok(Json(restored).into_response())
}

#[cfg(test)]
#[path = "../tests/datasets/restore/mod.rs"]
mod tests;
