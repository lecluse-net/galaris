//! Private standalone Contact acquisition. The observed message and the
//! directory snapshots never become replayable API inference requests.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::{
    decision_execution::PROFILE_BINDING,
    model_admission::{
        AdmissionError,
        decision::{DecisionProfileBinding, resolve_contact_in},
    },
    store::{InferenceAction, InferenceAuthority, InferenceStore, StoreError},
};
use crate::{
    app::{
        inference::{
            contracts::{
                InferenceError, InferenceOrigin, InferenceRequest, ModelParameters, Output,
            },
            decision::{DecisionQuestions},
            facade::InferenceFacade,
            structured_output::{StructuredMode, StructuredOutputSpec},
        },
    },
    core::crypto::Encryption,
};

const PURPOSE: &str = "contact_owner";
const SOURCE: &str = "contact_discovery";
const OWNER: &str = "galaris.contact.owner/v2";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Origin {
    job: Uuid,
    token: Uuid,
    agent: i32,
    text_model: i32,
    binding: DecisionProfileBinding,
}

fn origin(authority: &InferenceAuthority) -> Result<Origin, InferenceError> {
    let claim = authority
        .origin_claim
        .as_ref()
        .ok_or(InferenceError::Forbidden)?;
    let proof: Origin =
        serde_json::from_value(claim.clone()).map_err(|_| InferenceError::Forbidden)?;
    if authority.authenticated_direct
        || authority.manual_driver
        || authority.messenger_origin
        || authority.requester_user_id.is_none()
        || authority.source_kind.as_deref() != Some(SOURCE)
        || authority.source_id.as_deref() != Some(proof.job.to_string().as_str())
        || proof.binding.contact_agent() != Some(proof.agent)
    {
        return Err(InferenceError::Forbidden);
    }
    Ok(proof)
}

pub(super) fn owns_decision(
    id: Uuid,
    request: &InferenceRequest,
    authority: &InferenceAuthority,
    binding: &DecisionProfileBinding,
) -> bool {
    request.run_id == id
        && request.purpose == PURPOSE
        && origin(authority).is_ok_and(|p| p.binding == *binding)
}

/// Validate the domain lease as well as the inference lease for every
/// physical primary, retry and fallback.
pub(super) async fn authorize(
    db: &mut PgConnection,
    id: Uuid,
    request: &InferenceRequest,
    authority: &InferenceAuthority,
    agent: Option<i32>,
) -> Result<(), StoreError> {
    let proof =
        origin(authority).map_err(|e| StoreError::Admission(AdmissionError::Inference(e)))?;
    let denied = || StoreError::Admission(AdmissionError::Inference(InferenceError::Forbidden));
    let requester = authority.requester_user_id.ok_or_else(denied)?;
    if request.run_id != id || request.purpose != PURPOSE || Some(proof.agent) != agent {
        return Err(denied());
    }
    let decision = match &request.output {
        Output::Decision { .. } if request.llm_id == proof.binding.primary_llm_id() => true,
        Output::Registered { spec }
            if matches!(spec.contract.as_str(), OWNER | "galaris.contact.owner/v1")
                && request.llm_id == proof.text_model =>
        {
            false
        }
        _ => return Err(denied()),
    };
    let prompt = serde_json::from_str(&request.prompt).map_err(|_| denied())?;
    #[cfg(test)]
    crate::bind_domain_adapters();
    AUTHORIZE.emit((
        db,
        proof.job,
        proof.token,
        proof.agent,
        requester,
        &prompt,
        decision,
    ))
    .await.expect("contact authorization bound at startup")
    .map_err(|_| denied())?;
    proof
        .binding
        .authorize_contact_text(db, requester, proof.text_model)
        .await
        .map_err(|error| StoreError::Admission(AdmissionError::Inference(error)))?;
    Ok(())
}

pub(super) fn is_source(authority: &InferenceAuthority) -> bool {
    authority.source_kind.as_deref() == Some(SOURCE)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Failure {
    Provider,
    Invalid,
    Storage,
    Budget,
    LostLease,
    Interrupted,
}

impl From<sqlx::Error> for Failure {
    fn from(_: sqlx::Error) -> Self {
        Self::Storage
    }
}
impl From<serde_json::Error> for Failure {
    fn from(_: serde_json::Error) -> Self {
        Self::Invalid
    }
}
impl From<crate::core::http::ApiError> for Failure {
    fn from(error: crate::core::http::ApiError) -> Self {
        if error.status().is_client_error() {
            Self::Invalid
        } else {
            Self::Storage
        }
    }
}

pub(crate) struct Job<'a> {
    pub id: Uuid,
    pub token: Uuid,
    pub agent_id: i32,
    pub source_kind: &'a str,
    pub source_ref: &'a str,
}

use crate::core::events::{Request, Reply};
pub(crate) static REQUESTER: Request<for<'a> fn((&'a mut PgConnection, &'a str, &'a str, i32)) -> Reply<'a, Result<Option<i32>, Failure>>> = Request::new("inference.contact_requester");
pub(crate) static AUTHORIZE: Request<for<'a> fn((&'a mut PgConnection, Uuid, Uuid, i32, i32, &'a Value, bool)) -> Reply<'a, Result<(), Failure>>> = Request::new("inference.contact_authorize");

pub(crate) struct Runtime {
    pub pool: PgPool,
    pub encryption: Option<Arc<Encryption>>,
}

pub(crate) fn failure(error: InferenceError) -> Failure {
    match error {
        InferenceError::BudgetExhausted => Failure::Budget,
        InferenceError::Storage => Failure::Storage,
        _ => Failure::Provider,
    }
}

impl Runtime {
    pub(crate) async fn submit(
        &self,
        job: Job<'_>,
        instructions: &str,
        prompt: &Value,
        questions: Option<DecisionQuestions>,
    ) -> Result<(Value, f64), Failure> {
        let mut tx = self.pool.begin().await?;
        let requester = {
            #[cfg(test)]
            crate::bind_domain_adapters();
            REQUESTER.emit((&mut *tx, job.source_kind, job.source_ref, job.agent_id)).await.expect("contact requester bound at startup")?
        }.ok_or(Failure::Invalid)?;
        let (binding, text_model) =
            resolve_contact_in(&mut tx, self.encryption.as_deref(), job.agent_id, requester)
                .await
                .map_err(failure)?;
        tx.commit().await?;
        let id = Uuid::new_v4();
        let decision = questions.is_some();
        let (llm_id, output, parameters) = if let Some(questions) = questions {
            (
                binding.primary_llm_id(),
                Output::Decision { questions },
                ModelParameters::default(),
            )
        } else {
            let spec = StructuredOutputSpec::specification(
                OWNER,
                StructuredMode::Tool,
                Default::default(),
            )
            .map_err(failure)?;
            let parameters = ModelParameters {
                temperature: Some(0.),
                additional: binding
                    .reasoning_effort
                    .as_ref()
                    .map(|effort| ("reasoning_effort".to_owned(), json!(effort)))
                    .into_iter()
                    .collect(),
                ..Default::default()
            };
            (text_model, Output::Registered { spec }, parameters)
        };
        let request = InferenceRequest {
            run_id: id,
            origin: InferenceOrigin::Standalone,
            llm_id,
            prompt: prompt.to_string(),
            system_prompt: instructions.to_owned(),
            history: Vec::new(),
            parameters,
            output,
            purpose: PURPOSE.into(),
            deadline_seconds: None,
        };
        InferenceFacade::validate(&request).map_err(failure)?;
        let mut stored = serde_json::to_value(&request)?;
        stored["agent_id"] = json!(job.agent_id);
        stored["correlation_ref"] = json!(format!("contact-discovery:{}", job.id));
        stored["private_contact_capture"] = json!(true);
        if decision {
            stored[PROFILE_BINDING] = json!(binding);
        } else if let Output::Registered { spec } = request.output {
            stored["api_request"] = json!({"request_limit":2,"output_retries":1,
                "output":spec,"model_field":"text_ultra_low_llm_id",
                "parameters":{"temperature":0.0},
                "profile_fallback_resolved":true,"allow_profile_fallback":false});
        }
        let authority = InferenceAuthority {
            requester_user_id: Some(requester),
            source_kind: Some(SOURCE.into()),
            source_id: Some(job.id.to_string()),
            origin_claim: Some(json!(Origin {
                job: job.id,
                token: job.token,
                agent: job.agent_id,
                text_model,
                binding
            })),
            ..Default::default()
        };
        let store = InferenceStore::new(self.pool.clone());
        let caller = CancellationToken::new();
        let _on_drop = caller.clone().drop_guard();
        tokio::spawn(async move {
            crate::app::inference::submission::submit_owned(&store, id, &stored, &authority, false)
                .await
                .map_err(|_| Failure::Storage)?;
            let (_, result) = tokio::select! {
                biased;
                _ = caller.cancelled() => {
                    let _ = store.command(id, InferenceAction::Stop, Uuid::new_v4(), None).await;
                    return Err(Failure::Interrupted);
                }
                reply = store.wait_for_reply(id) => reply.map_err(|_| Failure::Storage)?,
            };
            let result = result.ok_or(Failure::Provider)?;
            if result["success"] != true {
                return Err(if result["metadata"]["decision_http_status"] == 429
                    || result["metadata"]["error"] == InferenceError::BudgetExhausted.to_string()
                {
                    Failure::Budget
                } else {
                    Failure::Provider
                });
            }
            Ok((
                result["structured_output"].clone(),
                result["cost"].as_f64().unwrap_or_default(),
            ))
        })
        .await
        .map_err(|_| Failure::Storage)?
    }
}
