//! Copy a persisted executor trace under the current manager's agent scope.
#[cfg(test)]
mod tests;

use super::{
    datasets::{cases, missing_dataset},
    from_source::{Capture, save, scope},
    mcp::source_import::executor,
};
use crate::{
    app::{conversation, harness::contracts::InferenceError, voice},
    core::{
        http::{ApiError, AppState},
        user::Actor,
    },
};
use axum::{
    Json, Router,
    extract::{Path, State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::PgConnection;
use uuid::Uuid;

pub(super) fn routes() -> Router<AppState> {
    Router::new().route(
        "/api/evaluation/{mechanism}/datasets/{id}/cases/from-execution",
        post(import),
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    source_id: Uuid,
    name: Option<String>,
    confirmation_token: Option<String>,
}

fn invalid() -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        "Invalid executor capture.",
    )
}

fn failure(error: InferenceError) -> ApiError {
    match error {
        InferenceError::Storage => ApiError::internal(),
        InferenceError::Forbidden => {
            ApiError::new(StatusCode::NOT_FOUND, "Conversation turn not found.")
        }
        _ => invalid(),
    }
}

async fn work(
    db: &mut PgConnection,
    source: Uuid,
    owner: Option<i32>,
    headers: &HeaderMap,
) -> Result<Value, ApiError> {
    // A globally managed historical work may have no assigned agent.
    let mut row: Value = sqlx::query_scalar(
        "SELECT jsonb_build_object('label',w.label,'revision',w.revision,'objective',w.objective,
            'status',w.status,'language',w.data->>'language','driver',coalesce(a.agent_driver,''),
            'execution_result',w.execution_result,'agent',jsonb_build_object('first_name',a.first_name,
            'last_name',a.last_name,'code',a.code,'job_title',a.job_title,'personality',a.personality,
            'job_description',a.job_description))
         FROM work w LEFT JOIN LATERAL (
            SELECT * FROM agents WHERE id=w.agent_id AND deleted_at IS NULL FOR SHARE
         ) a ON true
         WHERE w.id=$1 AND w.deleted_at IS NULL AND ($2::integer IS NULL OR a.user_id=$2)
         FOR SHARE OF w",
    ).bind(source).bind(owner).fetch_optional(&mut *db).await?.ok_or_else(||cases::missing(headers))?;
    crate::app::work::result_content::hydrate(db, source, &mut row["execution_result"]).await?;
    let mut trace = executor::work_projection(&row, source).map_err(failure)?;
    // Preserve the prompt, reply and observed tool requests. The Lab is
    // readable independently of Work, so never copy checkpoints or raw results.
    let snapshot = &mut trace["capture"]["source"]["work"];
    snapshot["data"] = if row["language"].is_null() {
        json!({})
    } else {
        json!({"language":row["language"]})
    };
    let result = &row["execution_result"];
    let mut recorded = json!({});
    for key in ["prompt", "result"] {
        if result[key].is_string() {
            recorded[key] = result[key].clone();
        }
    }
    if let Some(messages) = result["messages"].as_array() {
        recorded["messages"] = Value::Array(messages.iter()
            .filter(|m|m["type"]=="tool" && m["tool_name"].is_string())
            .map(|m|json!({"type":"tool","tool_name":m["tool_name"],"tool_arguments":m["tool_arguments"]}))
            .collect());
    }
    snapshot["execution_result"] = recorded;
    Ok(trace)
}

async fn import(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path((key, dataset)): Path<(String, Uuid)>,
    request: Result<Json<Request>, JsonRejection>,
) -> Result<Response, ApiError> {
    let Json(request) = request.map_err(|_| invalid())?;
    if request
        .name
        .as_ref()
        .is_some_and(|s| s.chars().count() > 400 || s.contains('\0'))
        || request
            .confirmation_token
            .as_ref()
            .is_some_and(|s| s.chars().count() != 64)
    {
        return Err(invalid());
    }
    let (mut tx, owner) = scope(&state, &actor, &headers, &key).await?;
    sqlx::query(
        "SELECT id FROM lab_evaluation_datasets
         WHERE id=$1 AND mechanism=$2 AND deleted_at IS NULL",
    )
    .bind(dataset)
    .bind(&key)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| missing_dataset(&headers))?;
    let id = request.source_id;
    let mut trace = match key.as_str() {
        "work_executor" => work(&mut tx, id, owner, &headers).await?,
        "conversation_executor" | "voice_executor" => {
            let voice = key == "voice_executor";
            let raw = if voice {
                // Voice inspection spans multiple reads. Keep the manager,
                // session and turn bound together through case creation.
                sqlx::query(
                    "SELECT t.id FROM conversation_rounds t
                    JOIN voice_sessions s ON s.id=t.voice_session_id AND s.deleted_at IS NULL
                    JOIN messenger_rooms r ON r.id=s.messenger_room_id AND r.id=t.room_id
                    JOIN connections c ON c.id=r.connection_id
                    JOIN agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
                    WHERE t.id=$1 AND ($2::integer IS NULL OR a.user_id=$2)
                    FOR SHARE OF t,s,r,c,a",
                )
                .bind(id)
                .bind(owner)
                .fetch_optional(&mut *tx)
                .await?
                .ok_or_else(|| failure(InferenceError::Forbidden))?;
                Box::pin(voice::inspect_turn(&mut tx, owner, None, id)).await
            } else {
                Box::pin(conversation::inspect_round(&mut tx, owner, None, id)).await
            }
            .map_err(failure)?;
            let snapshot: Value = serde_json::from_str(&raw).map_err(|_| invalid())?;
            let mut trace = executor::conversation(&snapshot, voice, id).map_err(failure)?;
            if voice
                && trace["capture"]["fidelity"] == "partial"
                && let Some(sequence) = snapshot["turn"]["sequence"].as_i64()
            {
                trace["label"] = json!(format!("Voice turn {sequence}"));
            }
            trace
        }
        _ => {
            return Err(ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "The selected mechanism is not an executor benchmark",
            ));
        }
    };
    let mut capture = trace["capture"].take();
    capture["captured_at"] = json!(chrono::Utc::now());
    let source = Capture {
        work: (key == "work_executor").then_some(id),
        revision: serde_json::from_value(trace["revision"].clone()).map_err(|_| invalid())?,
        name: trace["label"].as_str().ok_or_else(invalid)?.to_owned(),
        reference: trace["reference"].take(),
        capture,
    };
    let case = match save(
        &mut tx,
        dataset,
        &key,
        request.name,
        json!(request.confirmation_token),
        source,
        Some(actor.user.id),
        &headers,
    )
    .await?
    {
        Ok(case) => case,
        Err(detail) => {
            tx.rollback().await?;
            return Ok((StatusCode::CONFLICT, Json(json!({"detail":detail}))).into_response());
        }
    };
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(case)).into_response())
}
