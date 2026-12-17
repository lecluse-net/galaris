//! Standalone named-profile decisions over the durable inference lifecycle.

use std::time::Duration;

use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode},
    routing::post,
};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    app::harness::{
        contracts::{InferenceOrigin, InferenceRequest, ModelParameters, Output},
        decision::{DecisionQuestions, DecisionResult},
        inference::InferenceFacade,
    },
    core::{
        http::{ApiError, AppState, localized},
        user::Actor,
    },
};

use super::{
    decision_execution::{DECISION_DEADLINE, PROFILE_BINDING, PURPOSE},
    inference_router::{map_admission_error, map_store_error, require_llm_api},
    model_admission::decision::{resolve_decision_profile, resolve_memory_duplicate_in},
    store::{InferenceAction, InferenceAuthority, InferenceStore},
};

#[cfg(test)]
mod tests;

pub(crate) fn routes() -> Router<AppState> {
    Router::new().route("/api/profile/decisions", post(decide))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProfileDecisionInput {
    model: String,
    prompt: String,
    #[serde(default)]
    system_prompt: String,
    questions: DecisionQuestions,
}

async fn decide(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Json(input): Json<ProfileDecisionInput>,
) -> Result<Json<DecisionResult>, ApiError> {
    require_llm_api(&state, &actor, &headers).await?;
    let binding = resolve_decision_profile(
        &state.pool,
        state.encryption.as_deref(),
        &input.model,
        actor.user.id,
        true,
    )
    .await
    .map_err(|error| map_admission_error(error, &headers))?;
    submit(&state, &actor, &headers, input, binding)
        .await
        .map(Json)
}

pub(crate) async fn memory_duplicate(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    agent: i32,
    questions: DecisionQuestions,
    prompt: String,
    system_prompt: String,
) -> Result<DecisionResult, ApiError> {
    let mut tx = state.pool.begin().await?;
    let binding = resolve_memory_duplicate_in(
        &mut tx,
        state.encryption.as_deref(),
        agent,
        actor.role_id,
        actor.user.id,
    )
    .await
    .map_err(|error| map_admission_error(error, headers))?;
    tx.commit().await?;
    let input = ProfileDecisionInput {
        model: binding.selector.clone(),
        prompt,
        system_prompt,
        questions,
    };
    submit(state, actor, headers, input, binding).await
}

async fn submit(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    input: ProfileDecisionInput,
    binding: super::model_admission::decision::DecisionProfileBinding,
) -> Result<DecisionResult, ApiError> {
    let id = Uuid::new_v4();
    let memory = binding.memory_scope();
    let request = InferenceRequest {
        run_id: id,
        llm_id: binding.primary_llm_id(),
        origin: InferenceOrigin::Standalone,
        prompt: input.prompt,
        system_prompt: input.system_prompt,
        history: Vec::new(),
        parameters: ModelParameters::default(),
        output: Output::Decision {
            questions: input.questions,
        },
        purpose: if memory.is_some() {
            crate::app::memory::deduplication::PURPOSE
        } else {
            PURPOSE
        }
        .into(),
        deadline_seconds: Some(DECISION_DEADLINE.as_secs_f64()),
    };
    InferenceFacade::validate(&request).map_err(|error| map_admission_error(error, &headers))?;
    let mut stored = serde_json::to_value(request).map_err(|_| ApiError::internal())?;
    if memory.is_none() {
        crate::app::agent::execution::bind_identity(&state.pool, actor, &mut stored)
            .await.map_err(|error| map_admission_error(error, headers))?;
    }
    stored["correlation_ref"] = json!(binding.selector);
    if let Some((agent, _)) = memory {
        stored["agent_id"] = json!(agent);
    }
    stored[PROFILE_BINDING] = serde_json::to_value(binding).map_err(|_| ApiError::internal())?;

    let store = InferenceStore::new(state.pool.clone());
    let authority = InferenceAuthority {
        requester_user_id: Some(actor.user.id),
        api_token_label: actor.api_token_label.clone(),
        authenticated_direct: memory.is_none(),
        source_kind: memory.map(|_| "memory_duplicate".into()),
        source_id: memory.map(|_| id.to_string()),
        ..Default::default()
    };
    crate::app::agent::execution::submit_owned(&store, id, &stored, &authority, false)
        .await
        .map_err(|error| map_store_error(error, &headers))?;
    let mut stop = StopOnDisconnect {
        id,
        store: Some(store.clone()),
    };
    let deadline = DECISION_DEADLINE + Duration::from_secs(2);
    let completed = tokio::select! {
        _ = state.shutdown.cancelled() => return Err(decision_failure(&headers, StatusCode::SERVICE_UNAVAILABLE)),
        result = tokio::time::timeout(deadline, terminal_result(&store, id, &headers)) => result,
    }
    .map_err(|_| decision_failure(&headers, StatusCode::BAD_GATEWAY))??;
    stop.store = None;
    if completed["success"] == true {
        return serde_json::from_value(completed["structured_output"].clone())
            .map_err(|_| ApiError::internal());
    }
    let status = match completed
        .pointer("/metadata/decision_http_status")
        .and_then(Value::as_u64)
    {
        Some(429) => StatusCode::TOO_MANY_REQUESTS,
        _ => StatusCode::BAD_GATEWAY,
    };
    Err(
        match completed.pointer("/metadata/error").and_then(Value::as_str) {
            Some(message) => ApiError::new(status, message),
            None => decision_failure(&headers, status),
        },
    )
}

async fn terminal_result(
    store: &InferenceStore,
    id: Uuid,
    headers: &HeaderMap,
) -> Result<Value, ApiError> {
    let mut poll = tokio::time::interval(Duration::from_millis(250));
    poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        poll.tick().await;
        let snapshot = store
            .read(id)
            .await
            .map_err(|error| map_store_error(error, headers))?;
        if snapshot.status.is_terminal() {
            return snapshot
                .attempts
                .into_iter()
                .last()
                .and_then(|attempt| attempt.result)
                .ok_or_else(ApiError::internal);
        }
    }
}

fn decision_failure(headers: &HeaderMap, status: StatusCode) -> ApiError {
    ApiError::new(
        status,
        localized(
            headers,
            [
                "Decision inference did not complete.",
                "L’inférence de décision n’a pas abouti.",
                "决策推理未完成。",
            ],
        ),
    )
}

struct StopOnDisconnect {
    id: Uuid,
    store: Option<InferenceStore>,
}

impl Drop for StopOnDisconnect {
    fn drop(&mut self) {
        if let Some(store) = self.store.take() {
            let id = self.id;
            tokio::spawn(async move {
                if let Err(error) = store
                    .command(id, InferenceAction::Stop, Uuid::new_v4(), None)
                    .await
                {
                    tracing::debug!(inference_id = %id, %error, "Decision cancellation raced completion");
                }
            });
        }
    }
}
