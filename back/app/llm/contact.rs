//! Private standalone Contact acquisition. The observed message and the
//! directory snapshots never become replayable API inference requests.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool};
use std::{sync::Arc, time::Duration};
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
        contact::acquisition::{self, Failure, Job, Owner, Provider},
        harness::{
            contracts::{
                InferenceError, InferenceOrigin, InferenceRequest, ModelParameters, Output,
            },
            decision::{DecisionQuestions, DecisionResult},
            inference::InferenceFacade,
            structured_output::{StructuredMode, StructuredOutputSpec},
        },
    },
    core::params::crypto::Encryption,
};

const PURPOSE: &str = "contact_owner";
const SOURCE: &str = "contact_discovery";
const OWNER: &str = "galaris.contact.owner/v1";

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
            if spec.contract == OWNER && request.llm_id == proof.text_model =>
        {
            false
        }
        _ => return Err(denied()),
    };
    let prompt = serde_json::from_str(&request.prompt).map_err(|_| denied())?;
    acquisition::source::authorize(
        db,
        proof.job,
        proof.token,
        proof.agent,
        requester,
        &prompt,
        decision,
    )
    .await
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

struct Runtime {
    pool: PgPool,
    encryption: Option<Arc<Encryption>>,
}

fn failure(error: InferenceError) -> Failure {
    match error {
        InferenceError::BudgetExhausted => Failure::Budget,
        InferenceError::Storage => Failure::Storage,
        _ => Failure::Provider,
    }
}

impl Runtime {
    async fn submit(
        &self,
        job: &Job,
        instructions: &str,
        prompt: &Value,
        questions: Option<DecisionQuestions>,
    ) -> Result<(Value, f64), Failure> {
        let mut tx = self.pool.begin().await?;
        let requester = job.requester(&mut tx).await?.ok_or(Failure::Invalid)?;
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
                max_output_tokens: Some(800),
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
            deadline_seconds: Some(120.),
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
                "parameters":{"temperature":0.0,"max_tokens":800},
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
            crate::app::agent::execution::submit_owned(&store, id, &stored, &authority, false)
                .await
                .map_err(|_| Failure::Storage)?;
            loop {
                tokio::select! {
                    _=caller.cancelled() => {
                        let _ = store.command(id,InferenceAction::Stop,Uuid::new_v4(),None).await;
                        return Err(Failure::Interrupted);
                    }
                    _=tokio::time::sleep(Duration::from_millis(250)) => {}
                }
                let (status, result) = store
                    .current_result(id)
                    .await
                    .map_err(|_| Failure::Storage)?;
                if status.is_terminal() {
                    let result = result.ok_or(Failure::Provider)?;
                    if result["success"] != true {
                        return Err(
                            if result["metadata"]["decision_http_status"] == 429
                                || result["metadata"]["error"]
                                    == InferenceError::BudgetExhausted.to_string()
                            {
                                Failure::Budget
                            } else {
                                Failure::Provider
                            },
                        );
                    }
                    return Ok((
                        result["structured_output"].clone(),
                        result["cost"].as_f64().unwrap_or_default(),
                    ));
                }
            }
        })
        .await
        .map_err(|_| Failure::Storage)?
    }
}

impl Provider for Runtime {
    async fn budget_blocked(&self, db: &mut PgConnection, job: &Job) -> Result<bool, Failure> {
        match job.requester(db).await {
            Ok(Some(user)) => super::model_admission::contact_budget_blocked(db, user)
                .await
                .map_err(failure),
            Ok(None) | Err(Failure::Invalid) => Ok(false),
            Err(error) => Err(error),
        }
    }

    async fn owner(
        &self,
        job: &Job,
        instructions: &str,
        prompt: Value,
    ) -> Result<(Owner, f64), Failure> {
        let (result, cost) = self.submit(job, instructions, &prompt, None).await?;
        Ok((serde_json::from_value(result)?, cost))
    }

    async fn decision(
        &self,
        job: &Job,
        instructions: &str,
        prompt: &Value,
        choices: &[String],
    ) -> Result<(String, Value, f64), Failure> {
        let mut criteria = json!({"create":"Create a new named contact.","ignore":"No valid coordinate asserted.",
            "unresolved":"Insufficient evidence of ownership or platform."});
        for item in prompt["contacts"].as_array().ok_or(Failure::Invalid)? {
            let key = item["id"].as_str().ok_or(Failure::Invalid)?;
            if !choices.iter().any(|choice| choice == key) {
                return Err(Failure::Invalid);
            }
            criteria[key] = json!(format!(
                "Enrich this exact contact: {}.",
                item["name"].as_str().unwrap_or_default()
            ));
        }
        let questions: DecisionQuestions = serde_json::from_value(json!({"owner":{
            "instructions":instructions,"criteria":criteria
        }}))?;
        let (trace, cost) = self
            .submit(job, instructions, prompt, Some(questions.clone()))
            .await?;
        let result: DecisionResult = serde_json::from_value(trace.clone())?;
        result.validate(&questions).map_err(|_| Failure::Invalid)?;
        let choice = result
            .answers
            .get("owner")
            .ok_or(Failure::Invalid)?
            .choice
            .clone();
        Ok((choice, trace, cost))
    }
}

pub(crate) async fn serve(
    pool: PgPool,
    encryption: Option<Arc<Encryption>>,
    stop: CancellationToken,
) {
    let runtime = Runtime { pool, encryption };
    let mut timer = tokio::time::interval(Duration::from_secs(2));
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            biased;
            _ = stop.cancelled() => break,
            _ = timer.tick() => {}
        }
        let ready = sqlx::query_scalar::<_, bool>(
            "SELECT to_regclass('public.contact_discovery_jobs') IS NOT NULL",
        )
        .fetch_one(&runtime.pool)
        .await
        .unwrap_or(false);
        if ready
            && let Err(error) = acquisition::process(&runtime.pool, &runtime, &stop).await
            && error != Failure::Interrupted
        {
            tracing::warn!(?error, "Contact acquisition turn failed");
        }
    }
}
