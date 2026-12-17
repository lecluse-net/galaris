//! LLM port for one Document summary segment. It never writes a Document.

use std::time::Duration;

use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    app::harness::{
        contracts::{InferenceError, InferenceOrigin, InferenceRequest, ModelParameters, Output},
        inference::InferenceFacade,
        structured_output::{DOCUMENT_SUMMARY, StructuredMode, StructuredOutputSpec},
    },
    core::http::AppState,
};

use super::{
    model_admission::{prepare_direct_model, prepare_metered_model},
    profile_selection::{StandaloneProfileSelection, resolve_summary_model},
    store::{InferenceAction, InferenceAuthority, InferenceState, InferenceStore, StoreError},
};

#[cfg(test)]
mod tests;

const PURPOSE: &str = "document_summary_regenerate";
const POLL_INTERVAL: Duration = Duration::from_millis(250);
pub(crate) const PRIVATE_REQUEST_FIELD: &str = "private_document_summary";

pub(super) fn is_private_request(request: &Value) -> bool {
    request[PRIVATE_REQUEST_FIELD] == true
}

pub(crate) struct DocumentSummaryModel {
    agent_id: Option<i32>,
    llm_id: i32,
    selection: StandaloneProfileSelection,
}

impl DocumentSummaryModel {
    pub(crate) async fn resolve(
        state: &AppState,
        owner_agent_id: Option<i32>,
    ) -> Result<Self, InferenceError> {
        let (llm_id, selection) = resolve_summary_model(&state.pool, owner_agent_id, PURPOSE)
            .await
            .map_err(|_| InferenceError::Storage)?
            .ok_or(InferenceError::Unavailable(
                "No Dream model is configured for this resource.",
            ))?;
        Ok(Self {
            agent_id: owner_agent_id,
            llm_id,
            selection,
        })
    }

    pub(crate) async fn summarize(
        &self,
        state: &AppState,
        requester_user_id: i32,
        prompt: String,
        system_prompt: &str,
    ) -> Result<String, InferenceError> {
        let id = Uuid::new_v4();
        let encryption = state.encryption.as_deref();
        let spec = StructuredOutputSpec::specification(
            DOCUMENT_SUMMARY,
            StructuredMode::Tool,
            Default::default(),
        )?;
        let request = InferenceRequest {
            run_id: id,
            origin: InferenceOrigin::Standalone,
            llm_id: self.llm_id,
            prompt,
            system_prompt: system_prompt.to_owned(),
            history: Vec::new(),
            parameters: ModelParameters {
                temperature: Some(0.0),
                max_output_tokens: Some(1200),
                additional: self
                    .selection
                    .reasoning_effort
                    .as_ref()
                    .map(|effort| ("reasoning_effort".to_owned(), json!(effort)))
                    .into_iter()
                    .collect(),
                ..Default::default()
            },
            output: Output::Registered { spec: spec.clone() },
            purpose: PURPOSE.to_owned(),
            deadline_seconds: None,
        };
        InferenceFacade::validate(&request)?;
        let mut subscription_fallback_prepared = false;
        let mut admitted_request = request.clone();
        let model = match prepare_direct_model(
            &state.pool,
            encryption,
            self.llm_id,
            requester_user_id,
            true,
        )
        .await
        {
            Err(InferenceError::SubscriptionDenied) => {
                let fallback = self
                    .selection
                    .fallback
                    .as_ref()
                    .ok_or(InferenceError::SubscriptionDenied)?;
                let model = prepare_metered_model(
                    &state.pool,
                    encryption,
                    fallback.llm_id,
                    requester_user_id,
                    true,
                )
                .await?;
                fallback.apply_to(&mut admitted_request);
                subscription_fallback_prepared = true;
                model
            }
            admitted => admitted?,
        };
        model.driver.validate_request(&admitted_request)?;
        let mut stored = serde_json::to_value(request).map_err(|_| InferenceError::Storage)?;
        stored["agent_id"] = json!(self.agent_id);
        // The worker needs the output/retry policy below, but an inference API
        // token does not grant access to this Document's contents or replay.
        stored[PRIVATE_REQUEST_FIELD] = Value::Bool(true);
        stored["api_request"] = json!({
            "request_limit": 1,
            "output_retries": 0,
            "output": spec,
            "model_field": "text_ultra_low_llm_id",
            "parameters": {"temperature": 0.0, "max_tokens": 1200},
            "profile_fallback_resolved": true,
            "allow_profile_fallback": true,
        });
        let authority = InferenceAuthority {
            requester_user_id: Some(requester_user_id),
            authenticated_direct: true,
            profile_fallback: self.selection.fallback.clone(),
            subscription_fallback_prepared,
            ..Default::default()
        };
        let store = InferenceStore::new(state.pool.clone());
        // A dropped request may never publish a summary. Stop its exact
        // submitted inference rather than leaving a paid orphan in the queue.
        let caller = CancellationToken::new();
        let _on_drop = caller.clone().drop_guard();
        let shutdown = state.shutdown.clone();
        tokio::spawn(async move {
            if caller.is_cancelled() || shutdown.is_cancelled() {
                return Err(InferenceError::Cancelled);
            }
            crate::app::agent::execution::submit_owned(&store, id, &stored, &authority, false)
                .await
                .map_err(store_error)?;
            tokio::select! {
                biased;
                _ = caller.cancelled() => stop(&store, id).await,
                _ = shutdown.cancelled() => stop(&store, id).await,
                result = await_description(&store, id) => result,
            }
        })
        .await
        .map_err(|_| InferenceError::Storage)?
    }
}

async fn stop(store: &InferenceStore, id: Uuid) -> Result<String, InferenceError> {
    match store
        .command(id, InferenceAction::Stop, Uuid::new_v4(), None)
        .await
    {
        Ok(_) | Err(StoreError::Conflict(_)) => Err(InferenceError::Cancelled),
        Err(error) => Err(store_error(error)),
    }
}

async fn await_description(store: &InferenceStore, id: Uuid) -> Result<String, InferenceError> {
    loop {
        let (status, result) = store.current_result(id).await.map_err(store_error)?;
        match status {
            InferenceState::Completed => return description(result.as_ref()),
            InferenceState::Failed => {
                return Err(InferenceError::InvalidOutput(
                    "The document summary inference did not complete successfully.",
                ));
            }
            InferenceState::Paused | InferenceState::Stopped | InferenceState::Interrupted => {
                return Err(InferenceError::Cancelled);
            }
            _ => tokio::time::sleep(POLL_INTERVAL).await,
        }
    }
}

fn description(result: Option<&Value>) -> Result<String, InferenceError> {
    let text = result
        .filter(|value| value["success"] == true)
        .and_then(|value| value["structured_output"]["description"].as_str())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or(InferenceError::InvalidOutput(
            "The model returned an empty summary.",
        ))?;
    Ok(text.to_owned())
}

fn store_error(error: StoreError) -> InferenceError {
    match error {
        StoreError::Admission(error) => error.inference_error(),
        _ => InferenceError::Storage,
    }
}
