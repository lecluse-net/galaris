//! Process authoring can name models and profiles but cannot inspect
//! provider credentials or authorize a generation through these selectors.
use super::preparation::PromptBuilder;
use super::{
    model_admission::{
        AdmissionError,
        decision::{DecisionProfileBinding, decision_provider, process_gate},
    },
    store::{InferenceAuthority, InferenceState, InferenceStore, StoreError},
};
use crate::app::inference::submission::submit_owned_in;
use crate::app::inference::{
    contracts::{InferenceError, InferenceOrigin, InferenceRequest, ModelParameters, Output},
    facade::InferenceFacade,
    structured_output::{StructuredMode, StructuredOutputSpec},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, PgPool, Postgres, Transaction};
use uuid::Uuid;

const PURPOSE: &str = "process.exec";
const BINARY: &str = "galaris.process.binary-answer/v1";

use crate::app::process::capabilities::{self, ModelReply, ModelRequest, Occurrence, ProcessCall, Selector};

/// Evidence for the page of runs already authorized by Process.
pub(crate) async fn calls(
    db: &mut PgConnection,
    runs: &[Uuid],
) -> Result<Vec<ProcessCall>, sqlx::Error> {
    if runs.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_as(
        "SELECT process_run_id, id, work_id, purpose, provider_name, requested_model,
                effective_model, status, duration, input_tokens, cache_read_tokens,
                output_tokens, total_tokens, cost, error, started_at
         FROM public.llm_calls WHERE process_run_id=ANY($1) AND deleted_at IS NULL
         ORDER BY process_run_id, started_at, id",
    )
    .bind(runs)
    .fetch_all(db)
    .await
}

pub(super) async fn resolve_selector(
    selector: &Selector,
    db: &mut PgConnection,
) -> Result<Option<(i32, Option<crate::app::llm::profile_selection::FallbackModel>)>, sqlx::Error> {
    match selector {
        Selector::Explicit(model) => Ok(Some((*model, None))),
        Selector::Gate { profile, .. } => Ok(gate_profile(db, *profile, false)
            .await?
            .map(|m| (m.llm_id, Some(m)))),
        Selector::Text { profile, tier } => {
            Ok(crate::app::llm::profile_selection::process_tier(db, *profile, tier)
                .await?
                .map(|m| (m.llm_id, Some(m))))
        }
    }
}

async fn backup_model(
    selector: &Selector,
    db: &mut PgConnection,
    primary: i32,
) -> Result<Option<crate::app::llm::profile_selection::FallbackModel>, sqlx::Error> {
    let Selector::Gate { alternate, .. } = selector else {
        return Ok(None);
    };
    Ok(gate_profile(db, *alternate, true)
        .await?
        .filter(|m| m.llm_id != primary))
}

async fn gate_profile(
    db: &mut PgConnection,
    profile: Option<i32>,
    fallback: bool,
) -> Result<Option<crate::app::llm::profile_selection::FallbackModel>, sqlx::Error> {
    let id = if profile.is_none() && !fallback {
        crate::app::llm::profile_selection::current_profile_id(db).await?
    } else {
        profile
    };
    Ok(sqlx::query_as::<_, (i32, i32, Option<String>, String)>(
        "SELECT p.id,p.decision_llm_id,c.catalog_code,c.provider_type FROM public.llm_profiles p
         JOIN public.llms m ON m.id=p.decision_llm_id JOIN public.llm_providers c ON c.id=m.llm_provider_id
         WHERE (p.id=$1 OR ($1::integer IS NULL AND $2 AND p.is_default_fallback))
           AND m.deleted_at IS NULL AND c.deleted_at IS NULL AND c.is_active
           AND m.service_capabilities ? 'decision'
         ORDER BY p.id LIMIT 1 FOR SHARE OF p")
        .bind(id).bind(fallback).fetch_optional(db).await?
        .filter(|(_, _, code, kind)| decision_provider(code.as_deref(), kind).is_some())
        .map(|(profile_id, llm_id, _, _)| crate::app::llm::profile_selection::FallbackModel {
            profile_id, llm_id, reasoning_effort: None,
        }))
}


#[derive(serde::Serialize, serde::Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Decision {
    pub run: Uuid,
    pub node: Uuid,
    pub attempt: Uuid,
    pub agent: i32,
    pub requester: i32,
    pub model: i32,
    #[serde(default)]
    pub tier: Option<crate::app::llm::profile_selection::FallbackModel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backup: Option<crate::app::llm::profile_selection::FallbackModel>,
    #[serde(default)]
    pub task: bool,
}

pub(crate) enum ResultState {
    Pending,
    Failed,
    Complete(Value),
}

impl Decision {
    fn schema(&self) -> &'static str {
        if self.task {
            "galaris.process.work-answer/v1"
        } else {
            BINARY
        }
    }

    pub(crate) async fn can_admit(&self, db: &mut PgConnection) -> Result<bool, sqlx::Error> {
        let row = sqlx::query_as::<_, (Option<String>, String, bool, bool)>(
            "SELECT p.catalog_code,p.provider_type,m.service_capabilities ? 'decision',
                    m.service_capabilities ? 'chat'
            FROM public.llms m JOIN public.llm_providers p
            ON p.id=m.llm_provider_id WHERE m.id=$1 AND p.is_active AND p.deleted_at IS NULL
            AND m.deleted_at IS NULL",
        )
        .bind(self.model)
        .fetch_optional(db)
        .await?;
        Ok(row.is_some_and(|(code, kind, decision, chat)| {
            if !self.task && decision {
                decision_provider(code.as_deref(), &kind).is_some()
            } else {
                (self.task || self.tier.is_none()) && chat
            }
        }))
    }

    async fn uses_decision(&self, db: &mut PgConnection) -> Result<bool, sqlx::Error> {
        if self.task {
            return Ok(false);
        }
        sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM public.llms WHERE id=$1
            AND deleted_at IS NULL AND service_capabilities ? 'decision')",
        )
        .bind(self.model)
        .fetch_one(db)
        .await
    }

    pub(crate) async fn budget_blocked(&self, db: &mut PgConnection) -> Result<bool, sqlx::Error> {
        super::model_admission::contact_budget_blocked(db, self.requester)
            .await
            .map_err(|_| sqlx::Error::Protocol("Cannot verify Process budget".into()))
    }
    pub(crate) fn identity(&self) -> Uuid {
        inference_id(self.attempt)
    }

    pub(crate) async fn enqueue(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        pool: &PgPool,
        prompt: &str,
        inputs: &Value,
    ) -> Result<bool, sqlx::Error> {
        let spec = StructuredOutputSpec::specification(
            self.schema(),
            StructuredMode::Prompted,
            Default::default(),
        )
        .map_err(|_| sqlx::Error::Protocol("Missing Process answer schema".into()))?;
        let binding = if self.uses_decision(tx).await? {
            let Some(binding) = process_gate(tx, self).await? else {
                return Ok(false);
            };
            Some(binding)
        } else {
            None
        };
        let output = if binding.is_some() {
            let Some(questions) = crate::modules::Prompts::process_questions(prompt) else {
                return Ok(false);
            };
            Output::Decision { questions }
        } else {
            Output::Registered { spec: spec.clone() }
        };
        let request = InferenceRequest {
            run_id: self.identity(),
            origin: InferenceOrigin::Standalone,
            llm_id: self.model,
            prompt: prompt.to_owned(),
            system_prompt: crate::modules::Prompts::process(tx, self.agent).await?,
            history: vec![],
            parameters: ModelParameters {
                additional: self
                    .tier
                    .as_ref()
                    .and_then(|tier| tier.reasoning_effort.as_ref())
                    .map(|effort| ("reasoning_effort".to_owned(), json!(effort)))
                    .into_iter()
                    .collect(),
                ..Default::default()
            },
            output,
            purpose: PURPOSE.into(),
            deadline_seconds: None,
        };
        if InferenceFacade::validate(&request).is_err() {
            return Ok(false);
        }
        let mut stored = json!(request);
        if let Some(binding) = binding {
            stored[super::decision_execution::PROFILE_BINDING] = json!(binding);
        }
        stored["correlation_ref"] = json!(format!("process-attempt:{}", self.attempt));
        stored["agent_id"] = json!(self.agent);
        // The authorized occurrence detail also needs the typed input at
        // admission. Current Process variables may already have changed.
        stored["process_inputs"] = inputs.clone();
        let limit = if let Some(model) = &self.backup {
            stored["fallback_decision_llm_id"] = json!(model.llm_id);
            2
        } else {
            1
        };
        stored["api_request"] = json!({"request_limit":limit,"output_retries":0,"allow_profile_fallback":false,"output":spec});
        let mut claim = json!(self);
        claim["prompt_digest"] = json!(hex::encode(Sha256::digest(request.system_prompt.as_bytes())));
        let authority = InferenceAuthority {
            requester_user_id: Some(self.requester),
            source_kind: Some("process".into()),
            source_id: Some(self.run.to_string()),
            origin_claim: Some(claim),
            ..Default::default()
        };
        let store = InferenceStore::new(pool.clone());
        match submit_owned_in(&store, tx, self.identity(), &stored, &authority, false).await {
            Ok(_) => Ok(true),
            Err(error @ StoreError::Database(_)) => Err(storage(error)),
            Err(error) => {
                tracing::warn!(attempt=%self.attempt, %error, "Cannot admit Process inference");
                Ok(false)
            }
        }
    }

    pub(crate) async fn observe(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        pool: &PgPool,
    ) -> Result<ResultState, sqlx::Error> {
        let terminal = InferenceStore::new(pool.clone())
            .terminal_in(tx, self.identity())
            .await;
        let (request, authority, status, result) = match terminal {
            Ok(Some(terminal)) => terminal,
            Ok(None) => return Ok(ResultState::Pending),
            Err(error @ StoreError::Database(_)) => return Err(storage(error)),
            Err(error) => {
                // The paid call is terminal. A missing or corrupt receipt
                // cannot choose a branch or keep the BPMN marking waiting.
                tracing::warn!(attempt=%self.attempt, %error, "Cannot restore Process inference");
                return Ok(ResultState::Failed);
            }
        };
        if status != InferenceState::Completed
            || !result.success
            || request["purpose"] != PURPOSE
            || request["llm_id"] != self.model
            || origin(&authority).as_ref() != Some(self)
        {
            return Ok(ResultState::Failed);
        }
        if self.uses_decision(tx).await? {
            let Some(binding) = process_gate(tx, self).await? else {
                return Ok(ResultState::Failed);
            };
            if request[super::decision_execution::PROFILE_BINDING] != json!(binding) {
                return Ok(ResultState::Failed);
            }
            return Ok(
                match result
                    .structured_output
                    .as_ref()
                    .and_then(|v| v.pointer("/answers/decision/choice"))
                    .and_then(Value::as_str)
                {
                    Some(choice) if choice == "otherwise" || choice.starts_with("case_") => {
                        ResultState::Complete(json!(choice))
                    }
                    Some("true") => ResultState::Complete(Value::Bool(true)),
                    Some("false") => ResultState::Complete(Value::Bool(false)),
                    _ => ResultState::Failed,
                },
            );
        }
        if request
            .get(super::decision_execution::PROFILE_BINDING)
            .is_some()
        {
            return Ok(ResultState::Failed);
        }
        Ok(result
            .structured_output
            .and_then(|mut v| {
                if self.task {
                    v.get_mut("output")
                        .filter(|o| o.is_object())
                        .map(Value::take)
                } else {
                    v.get_mut("decision")
                        .filter(|o| o.is_boolean())
                        .map(Value::take)
                }
            })
            .map_or(ResultState::Failed, ResultState::Complete))
    }
}

fn inference_id(attempt: Uuid) -> Uuid {
    Uuid::new_v5(&attempt, b"simple-llm")
}

/// Called only after Process has authorized this exact occurrence. Never
/// expose the system instructions, provider details or execution reference.
pub(crate) async fn occurrence_input(
    db: &mut PgConnection,
    run: Uuid,
    node: Uuid,
    attempt: Uuid,
) -> Result<(String, Value), sqlx::Error> {
    let id = inference_id(attempt);
    let stored = sqlx::query_scalar::<_, Value>(
        "SELECT request FROM public.llm_inferences
         WHERE id=$1 AND request->>'purpose'=$2 AND request ? 'run_file'
           AND request->'run_id'=to_jsonb(id)
           AND authority->>'source_kind'='process'
           AND authority->'source_id'=to_jsonb($3::uuid)
           AND authority#>'{origin_claim,run}'=to_jsonb($3::uuid)
           AND authority#>'{origin_claim,node}'=to_jsonb($4::uuid)
           AND authority#>'{origin_claim,attempt}'=to_jsonb($5::uuid)",
    )
    .bind(id)
    .bind(PURPOSE)
    .bind(run)
    .bind(node)
    .bind(attempt)
    .fetch_one(db)
    .await?;
    let mut request = super::store::hydrate_input(id, stored).await.map_err(storage)?;
    let Value::String(prompt) = request["prompt"].take() else {
        return Err(storage(StoreError::storage()));
    };
    if !request["process_inputs"].is_object() {
        return Err(storage(StoreError::storage()));
    }
    Ok((prompt, request["process_inputs"].take()))
}

pub(super) fn owns_gate(
    id: Uuid,
    request: &InferenceRequest,
    authority: &InferenceAuthority,
    binding: &DecisionProfileBinding,
) -> bool {
    let Some(d) = origin(authority) else {
        return false;
    };
    !authority.authenticated_direct
        && !d.task
        && d.tier.as_ref().map(|m| m.profile_id) == binding.profile_id
        && d.backup.as_ref().map(|m| (m.profile_id, m.llm_id)) == binding.decision_alternate()
        && binding.process_agent() == Some(d.agent)
        && d.model == binding.primary_llm_id()
        && request.llm_id == d.model
        && d.identity() == id
        && request.run_id == id
        && request.purpose == PURPOSE
        && authority.origin_claim.as_ref().is_some_and(|claim|
            claim["prompt_digest"] == hex::encode(Sha256::digest(request.system_prompt.as_bytes())))
        && request.history.is_empty()
        && matches!(&request.output,Output::Decision{questions:actual} if crate::modules::Prompts::process_questions(&request.prompt).as_ref()==Some(actual))
}

fn storage(error: StoreError) -> sqlx::Error {
    match error {
        StoreError::Database(e) => e,
        _ => sqlx::Error::Protocol("Process inference storage rejected the operation".into()),
    }
}

fn origin(authority: &InferenceAuthority) -> Option<Decision> {
    if authority.source_kind.as_deref() != Some("process") {
        return None;
    }
    let mut claim = authority.origin_claim.clone()?;
    claim.as_object_mut()?.remove("prompt_digest");
    let d: Decision = serde_json::from_value(claim).ok()?;
    (authority.requester_user_id == Some(d.requester)
        && authority.source_id.as_ref() == Some(&d.run.to_string()))
    .then_some(d)
}

pub(super) fn call_owner(authority: &InferenceAuthority) -> Option<Uuid> {
    origin(authority).map(|d| d.run)
}

pub(super) async fn authorize(
    db: &mut PgConnection,
    id: Uuid,
    request: &InferenceRequest,
    authority: &InferenceAuthority,
) -> Result<i32, StoreError> {
    let denied = || StoreError::Admission(AdmissionError::Inference(InferenceError::Forbidden));
    let d = origin(authority).ok_or_else(denied)?;
    if d.identity() != id
        || request.run_id != id
        || request.llm_id != d.model
        || request.purpose != PURPOSE
        || request.system_prompt != crate::modules::Prompts::process(db, d.agent).await?
        || !request.history.is_empty()
        || !match &request.output {
            Output::Decision { questions: actual } => {
                d.uses_decision(db).await? && crate::modules::Prompts::process_questions(&request.prompt).as_ref() == Some(actual)
            }
            Output::Registered { spec } => {
                spec.contract == d.schema() && !d.uses_decision(db).await?
            }
            _ => false,
        }
        || !d.can_admit(db).await?
        || !authorize_decision(db, &d, &request.prompt).await?
    {
        return Err(denied());
    }
    Ok(d.agent)
}

pub(crate) async fn decision_models(db: &mut PgConnection) -> Result<Vec<Value>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT jsonb_build_object('id',m.id,'label',m.label,'provider',p.name,
              'chat',m.service_capabilities ? 'chat','decision',m.service_capabilities ? 'decision')
         FROM public.llms m JOIN public.llm_providers p ON p.id=m.llm_provider_id
         WHERE m.deleted_at IS NULL AND p.deleted_at IS NULL AND p.is_active
           AND m.service_capabilities ?| ARRAY['chat','decision'] ORDER BY m.label,m.id",
    )
    .fetch_all(db)
    .await
}

pub(crate) async fn profiles(db: &mut PgConnection) -> Result<Value, sqlx::Error> {
    let rows: Vec<(bool, Value)> = sqlx::query_as(
        "SELECT is_default_fallback,jsonb_build_object('id',id,'label',label)
         FROM public.llm_profiles ORDER BY id",
    )
    .fetch_all(&mut *db)
    .await?;
    let current = crate::app::llm::profile_selection::current_profile_id(db).await?;
    let fallback = rows
        .iter()
        .find(|(fallback, _)| *fallback)
        .map(|(_, profile)| &profile["id"]);
    Ok(
        json!({"profiles":rows.iter().map(|(_,profile)|profile).collect::<Vec<_>>(),
        "current_profile_id":current,"default_fallback_profile_id":fallback}),
    )
}

pub(crate) fn subscribe() {
    capabilities::CONSUMPTION.subscribe(|(db, runs, include_deleted)| Box::pin(async move {
        sqlx::query_as("SELECT process_run_id AS run_id, work_id,
            CASE WHEN correlation_ref LIKE 'process-attempt:%' THEN correlation_ref END AS correlation_ref,
            count(*) AS calls, count(*) FILTER (WHERE cost_estimated) AS estimated_calls,
            sum(cost ORDER BY id)::float8 AS cost, sum(inference_cost ORDER BY id)::float8 AS inference_cost,
            sum(duration ORDER BY id)::float8 AS duration, sum(total_tokens) AS total_tokens
            FROM public.llm_calls WHERE process_run_id=ANY($1) AND ($2 OR deleted_at IS NULL)
            GROUP BY 1,2,3")
            .bind(runs).bind(include_deleted).fetch_all(db).await
    })).expect("unique Process consumption responder");
    capabilities::WAITING_MODELS.subscribe(|(db, ids)| Box::pin(async move {
        sqlx::query_scalar("SELECT id FROM public.llm_inferences WHERE id=ANY($1) AND status IN ('queued','running')")
            .bind(ids).fetch_all(db).await
    })).expect("unique pending model responder");
    capabilities::STOP_INFERENCE.subscribe(|(db, run, node, attempt, id)| Box::pin(async move {
        super::store::stop_process_decision(db, run, node, attempt, id).await
            .map_err(|_| crate::core::http::ApiError::internal())
    })).expect("unique inference cancellation responder");
    capabilities::INFERENCE.subscribe(|(tx, request)| Box::pin(execute(tx, request)))
        .expect("unique inference responder");
    capabilities::MODEL_INPUT.subscribe(|(db, run, node, attempt)| Box::pin(occurrence_input(db, run, node, attempt)))
        .expect("unique model input responder");
    capabilities::CALLS.subscribe(|(db, runs)| Box::pin(calls(db, runs)))
        .expect("unique model calls responder");
    capabilities::MODELS.subscribe(|db| Box::pin(decision_models(db)))
        .expect("unique models responder");
    capabilities::PROFILES.subscribe(|db| Box::pin(profiles(db)))
        .expect("unique profiles responder");
}

async fn execute(
    tx: &mut Transaction<'_, Postgres>,
    request: ModelRequest<'_>,
) -> Result<ModelReply, sqlx::Error> {
    let ModelRequest { pool, run, node, agent, attempt, pending, selector, prompt, inputs, task } = request;
    let Some((model, tier)) = resolve_selector(selector, tx).await? else {
        return Ok(ModelReply::Failed);
    };
    let Some(requester) = crate::app::agent::lock_active_manager(tx, agent).await? else {
        return Ok(ModelReply::Failed);
    };
    let backup = backup_model(selector, tx, model).await?;
    let d = Decision { run, node, agent, attempt, requester, model, tier, backup, task };
    if let Some(id) = pending {
        if id != d.identity() {
            return Ok(ModelReply::Failed);
        }
        return Ok(match d.observe(tx, pool).await? {
            ResultState::Pending => ModelReply::Deferred,
            ResultState::Complete(value) if authorize_decision(tx, &d, prompt).await? => ModelReply::Decided(value),
            _ => ModelReply::Failed,
        });
    }
    if !d.can_admit(tx).await? {
        return Ok(ModelReply::Failed);
    }
    if d.budget_blocked(tx).await? {
        return Ok(ModelReply::Deferred);
    }
    crate::app::process::record_attempt(tx, node, attempt, d.identity(), prompt).await?;
    if authorize_decision(tx, &d, prompt).await? && d.enqueue(tx, pool, prompt, inputs).await? {
        Ok(ModelReply::Waiting)
    } else {
        Ok(ModelReply::Failed)
    }
}

pub(crate) async fn authorize_decision(
    db: &mut PgConnection, d: &Decision, prompt: &str,
) -> Result<bool, sqlx::Error> {
    let occurrence = Occurrence {
        run: d.run, node: d.node, agent: d.agent, attempt: d.attempt,
        requester: d.requester, task: d.task, identity: d.identity(),
    };
    let Some(selector) = crate::app::process::authorize_decision(db, &occurrence, prompt).await? else {
        return Ok(false);
    };
    Ok(resolve_selector(&selector, db).await? == Some((d.model, d.tier.clone()))
        && backup_model(&selector, db, d.model).await? == d.backup)
}

use crate::app::process::capabilities::CapabilityError;

impl From<CapabilityError> for super::contracts::InferenceError {
    fn from(error: CapabilityError) -> Self {
        match error {
            CapabilityError::InvalidRequest(detail) => Self::InvalidRequest(detail),
            CapabilityError::Unavailable(detail) => Self::Unavailable(detail),
            CapabilityError::Forbidden => Self::Forbidden,
            CapabilityError::Storage => Self::Storage,
        }
    }
}

impl From<super::contracts::InferenceError> for CapabilityError {
    fn from(error: super::contracts::InferenceError) -> Self {
        use super::contracts::InferenceError;
        match error {
            InferenceError::InvalidRequest(detail) => Self::InvalidRequest(detail),
            InferenceError::Forbidden | InferenceError::ConnectionDenied => Self::Forbidden,
            _ => Self::Storage,
        }
    }
}
