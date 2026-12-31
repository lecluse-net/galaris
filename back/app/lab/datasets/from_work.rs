//! Freeze an authorized Work's evidence using the same case contract as
//! direct journal imports. Never run the model or modify the source Work.

pub(in crate::app::lab) mod work_analysis;

use super::{create, store};
use crate::{
    app::{
        inference::contracts::InferenceError,
        lab::{
            from_source::{self, Capture},
            mcp::source_import::{dispatch, trace},
        },
    },
    core::{
        http::{ApiError, AppState, localized},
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
use serde_json::json;
use uuid::Uuid;

pub(super) fn routes() -> Router<AppState> {
    Router::new().route(
        "/api/evaluation/{mechanism}/datasets/{id}/cases/from-work",
        post(import),
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    work_id: Uuid,
    name: Option<String>,
    confirmation_token: Option<String>,
}

fn invalid() -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        "Invalid evaluation source",
    )
}

async fn import(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path((mechanism, dataset)): Path<(String, Uuid)>,
    input: Result<Json<Request>, JsonRejection>,
) -> Result<Response, ApiError> {
    let (mut tx, owner) = from_source::scope(&state, &actor, &headers, &mechanism).await?;
    let Json(input) = input.map_err(|_| invalid())?;
    if input
        .name
        .as_ref()
        .is_some_and(|v| v.contains('\0') || v.chars().count() > 400)
        || input
            .confirmation_token
            .as_ref()
            .is_some_and(|v| v.chars().count() != 64)
    {
        return Err(invalid());
    }
    let work = input.work_id;
    // Use the candidate list's visibility predicate and pin the manager link
    // through insertion. Memory recall revalidates it if it reopens the transaction.
    let (name, revision) = crate::app::work::lock_managed_revision(&mut tx, work, owner)
        .await?
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::NOT_FOUND,
                localized(&headers, ["Work not found", "Travail introuvable", "找不到工作"]),
            )
        })?;
    store::require_dataset(&mut tx, &mechanism, dataset, &headers).await?;
    let source = match mechanism.as_str() {
        "dispatcher" => {
            let mut row =
                dispatch::from_managed_work(&mut tx, work)
                    .await
                    .map_err(|err| match err {
                        InferenceError::Storage => ApiError::internal(),
                        _ => ApiError::new(
                            StatusCode::UNPROCESSABLE_ENTITY,
                            "No usable dispatch result for this work",
                        ),
                    })?;
            let mut capture = row["capture"].take();
            capture["captured_at"] = json!(chrono::Utc::now());
            Capture {
                name: name.trim().to_owned(),
                work: Some(work),
                revision: Some(revision),
                reference: row["reference"].take(),
                capture,
            }
        }
        "work_analysis" => {
            let evidence = Box::pin(work_analysis::work_analysis(
                &mut tx, work, owner, &actor, &state,
            ))
            .await?;
            Capture {
                name,
                work: Some(work),
                revision: None,
                reference: json!({}),
                capture: json!({"fidelity":"captured","input_data":evidence,
                    "output":create::template("work_analysis")?.expected_output}),
            }
        }
        "memory_extraction" => {
            let (reopened, source) = Box::pin(from_source::memory::load(
                tx, &state, &actor, &headers, work, owner,
            ))
            .await?;
            tx = reopened;
            if source.work != Some(work) {
                return Err(invalid());
            }
            source
        }
        "planner"
        | "goal_tracking"
        | "outcome_reflection"
        | "work_executor"
        | "conversation_executor"
        | "voice_executor" => {
            let call = trace::work_call(
                &mut tx,
                work,
                &mechanism,
                from_source::call::markers(&mechanism),
            )
            .await?
            .ok_or_else(invalid)?;
            from_source::call::load_for_work(&mut tx, &mechanism, &headers, call, owner, work)
                .await?
        }
        _ => return Err(invalid()),
    };
    let result = from_source::save(
        &mut tx,
        dataset,
        &mechanism,
        input.name,
        json!(input.confirmation_token),
        source,
        Some(actor.user.id),
        &headers,
    )
    .await?;
    match result {
        Ok(case) => {
            tx.commit().await?;
            Ok((StatusCode::CREATED, Json(case)).into_response())
        }
        Err(detail) => {
            tx.rollback().await?;
            Ok((StatusCode::CONFLICT, Json(json!({"detail":detail}))).into_response())
        }
    }
}

#[cfg(test)]
#[path = "../tests/datasets/from_work/mod.rs"]
pub(in crate::app::lab) mod tests;
