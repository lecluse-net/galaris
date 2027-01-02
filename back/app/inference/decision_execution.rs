//! Execute a named profile decision under the common inference lease and journal.
use crate::app::inference::rig::{ModelDriver, PhysicalCall};

use crate::app::inference::work_calls::WorkCalls;
use crate::{app::inference::turns::TurnDriver,modules::Turns};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::Duration,
};

use futures_util::StreamExt;
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::time::{self, MissedTickBehavior};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    app::inference::{
        contracts::{
            AIResult, Completion, DriverEvent, DriverStream, InferenceDriver, InferenceError,
            InferenceOrigin, InferenceRequest, ModelParameters, Output, Usage, UsageQuality,
        },
        decision::{DecisionQuestions, DecisionResult, DecisionUsage},
        facade::{InferenceFacade, PhysicalAgentEvent},
        structured_output::{StructuredMode, StructuredOutputSpec},
    },
    bridge::systemone::{DecisionError, DecisionFailure},
    core::crypto::Encryption,
};


use super::{
    context_warning::{ContextWarning, json_tokens, tokens},
    model_admission::{
        AdmissionError,
        decision::{
            AdmittedDecisionModel, DecisionPermit, DecisionProfileBinding, admit_decision_text,
            admit_dispatch_text, admit_specialized,
        },
    },
    store::{
        CallAdmission, Claim, DecisionTrace, DecisionUnavailableReason, ExecutionControl,
        InferenceAuthority, InferenceStore, StoreError,
    },
    worker::{account_physical, arbitration::{Controls, Ticket}},
};

pub(super) const PURPOSE: &str = "profile.decision";
pub(crate) const PROFILE_BINDING: &str = "decision_profile_binding";
const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(1);

pub(super) fn owns_lab_decision(
    id: Uuid,
    request: &InferenceRequest,
    authority: &InferenceAuthority,
    binding: &DecisionProfileBinding,
    stored: &Value,
) -> bool {
    let Some(run) = binding.lab_run() else {
        return false;
    };
    let Some(proof) = authority.origin_claim.as_ref() else {
        return false;
    };
    let Some(correlation) = proof["correlation_ref"].as_str().filter(|s| !s.is_empty()) else {
        return false;
    };
    request.run_id == id
        && matches!(request.origin, InferenceOrigin::Standalone)
        && matches!(request.output, Output::Decision { .. })
        && request.llm_id == binding.primary_llm_id()
        && authority.source_kind.as_deref() == Some("lab_run")
        && authority.source_id.as_ref() == Some(&run.to_string())
        && !authority.authenticated_direct
        && !authority.manual_driver
        && !authority.messenger_origin
        && stored["agent_id"].is_null()
        && stored["correlation_ref"] == correlation
        && (crate::app::inference::source_requests::sources().owns_lab)(id, request, authority)
}

pub(super) async fn execute(
    store: &InferenceStore,
    pool: &PgPool,
    encryption: Option<&Encryption>,
    claim: &Claim,
    request: &InferenceRequest,
    timeout_minutes: u16,
    shutdown: &CancellationToken,
) -> Result<(), StoreError> {
    let binding =
        serde_json::from_value::<DecisionProfileBinding>(claim.request[PROFILE_BINDING].clone());
    let (Ok(binding), Some(requester), Output::Decision { questions }) =
        (binding, claim.authority.requester_user_id, &request.output)
    else {
        return finish_error(store, claim, request, InferenceError::Forbidden, false).await;
    };
    let subject = match request.origin {
        InferenceOrigin::Standalone
            if binding.is_direct_profile()
                && claim.authority.authenticated_direct
                && request.run_id == claim.lease.inference_id
                && request.purpose == PURPOSE =>
        {
            None
        }
        InferenceOrigin::Standalone if binding.lab_run().is_some() => {
            if !owns_lab_decision(
                claim.lease.inference_id,
                request,
                &claim.authority,
                &binding,
                &claim.request,
            ) {
                return finish_error(store, claim, request, InferenceError::Forbidden, false).await;
            }
            None
        }
        InferenceOrigin::Standalone if binding.process_reply_agent().is_some() => {
            if !Turns::owns_reply_decision(
                claim.lease.inference_id, request, &claim.authority, &binding, &claim.request,
            ) {
                return finish_error(store, claim, request, InferenceError::Forbidden, false).await;
            }
            None
        }
        InferenceOrigin::Standalone if binding.process_agent().is_some() => {
            if !super::process::owns_gate(
                claim.lease.inference_id,
                request,
                &claim.authority,
                &binding,
            ) {
                return finish_error(store, claim, request, InferenceError::Forbidden, false).await;
            }
            None
        }
        InferenceOrigin::Standalone if binding.dream_agent().is_some() => {
            if !(super::model_admission::decision::message_source().owns)(
                claim.lease.inference_id,
                request,
                &claim.authority,
                &binding,
            ) {
                return finish_error(store, claim, request, InferenceError::Forbidden, false).await;
            }
            None
        }
        InferenceOrigin::Standalone if binding.contact_agent().is_some() => {
            if !super::contact::owns_decision(
                claim.lease.inference_id,
                request,
                &claim.authority,
                &binding,
            ) {
                return finish_error(store, claim, request, InferenceError::Forbidden, false).await;
            }
            None
        }
        InferenceOrigin::Standalone if binding.question_scope().is_some() => {
            if !super::decision_router::owns_question(claim.lease.inference_id,request,&claim.authority) {
                return finish_error(store,claim,request,InferenceError::Forbidden,false).await;
            }
            None
        }
        InferenceOrigin::Standalone if binding.memory_scope().is_some() => {
            if !(crate::app::inference::source_requests::sources().owns_duplicate)(
                claim.lease.inference_id,
                request,
                &claim.authority,
            ) {
                return finish_error(store, claim, request, InferenceError::Forbidden, false).await;
            }
            None
        }
        InferenceOrigin::Standalone if binding.goal_agent_id().is_some() => {
            let Ok(scope) =
                (crate::app::inference::source_requests::sources().tracking_scope)(claim.lease.inference_id, request, &claim.authority)
            else {
                return finish_error(store, claim, request, InferenceError::Forbidden, false).await;
            };
            if binding.goal_agent_id() != Some(scope.agent_id)
                || claim.request["agent_id"].as_i64() != Some(i64::from(scope.agent_id))
            {
                return finish_error(store, claim, request, InferenceError::Forbidden, false).await;
            }
            Some((scope.work_id, scope.attempt_id, scope.agent_id))
        }
        InferenceOrigin::Work {
            work_id,
            attempt_id,
        } if binding.is_work_dispatch()
            && !claim.authority.authenticated_direct
            && request.purpose == "agent.dispatch" =>
        {
            let Some(agent_id) = claim.request["agent_id"]
                .as_i64()
                .and_then(|id| i32::try_from(id).ok())
                .filter(|id| *id > 0)
            else {
                return finish_error(store, claim, request, InferenceError::Forbidden, false).await;
            };
            Some((work_id, attempt_id, agent_id))
        }
        _ => return finish_error(store, claim, request, InferenceError::Forbidden, false).await,
    };
    if request.llm_id != binding.primary_llm_id() {
        return finish_error(store, claim, request, InferenceError::Forbidden, false).await;
    }
    DecisionExecution {
        store,
        pool,
        encryption,
        claim,
        original: request,
        binding,
        subject,
        requester,
        timeout_minutes,
        shutdown,
    }
    .run(request, questions)
    .await
}

struct DecisionExecution<'a> {
    store: &'a InferenceStore,
    pool: &'a PgPool,
    encryption: Option<&'a Encryption>,
    claim: &'a Claim,
    original: &'a InferenceRequest,
    binding: DecisionProfileBinding,
    subject: Option<(Uuid, Uuid, i32)>,
    requester: i32,
    timeout_minutes: u16,
    shutdown: &'a CancellationToken,
}

impl DecisionExecution<'_> {
    async fn run(
        &self,
        request: &InferenceRequest,
        questions: &DecisionQuestions,
    ) -> Result<(), StoreError> {
        let mut alternate: Option<(Uuid, String)> = None;
        loop {
            let model = match admit_specialized(
                self.pool,
                self.encryption,
                &self.binding,
                self.requester,
                alternate.is_some(),
            )
            .await
            {
                Ok(model) => Arc::new(model),
                Err(error) => {
                    return finish_error(self.store, self.claim, request, error, false).await;
                }
            };
            let Some((call_id, turn)) = self
                .reserve(
                    &model.proof,
                    &model.provider_name,
                    Some(model.proof.decision_code()),
                    alternate.as_ref().map(|a| a.0),
                )
                .await?
            else {
                return Ok(());
            };
            let driver = NativeDecisionDriver::new(model.clone());
            let mut physical = request.clone();
            physical.llm_id = model.proof.llm_id();
            let (mut result, interrupted) = self.collect(call_id, &driver, physical, || {
                ContextWarning::check(model.context_length, || {
                    tokens(&request.system_prompt) + tokens(&request.prompt) + json_tokens(questions)
                })
            }).await?;
            if let Some((_, reason)) = &alternate
                && let Some(decision) = &mut result.structured_output
            {
                decision["fallback_reason"] = json!(reason);
                result.result = decision.to_string();
            }
            let evidence = driver.evidence();
            if let Some(usage) = evidence.usage {
                result.usage = usage;
            }
            if let Some(decision) = &result.structured_output {
                result.metadata.insert("decision".into(), decision.clone());
            }
            let mut fallback = None;
            if !result.success
                && !interrupted
                && let Some(error) = &evidence.error
            {
                if self.binding.goal_agent_id().is_some()
                    && result
                        .metadata
                        .get("goal_decision_source_invalid")
                        .and_then(Value::as_bool)
                        != Some(true)
                {
                    result
                        .metadata
                        .insert("goal_decision_provider_failed".into(), json!(true));
                }
                match error {
                    DecisionError::AccessDenied(status) => {
                        result
                            .metadata
                            .insert("decision_upstream_status".into(), json!(status.as_u16()));
                    }
                    DecisionError::Unavailable(failure) => {
                        fallback = Some(unavailable_reason(failure))
                    }
                    _ => {}
                }
                result
                    .metadata
                    .insert("error".into(), json!(error.to_string()));
            }
            let accounting = account_physical(&mut result, model.pricing);
            let trace =
                (evidence.model.is_some() || evidence.upstream_request_id.is_some()).then(|| {
                    DecisionTrace {
                        effective_model: evidence.model.as_deref().unwrap_or(&model.model_name),
                        upstream_request_id: evidence.upstream_request_id.as_deref(),
                    }
                });
            if alternate.is_none()
                && self.binding.has_alternate()
                && let Some(reason) = fallback
                && let Some(summary) = reason.summary()
                && self
                    .store
                    .settle_decision_unavailable(
                        &self.claim.lease,
                        call_id,
                        &result,
                        accounting.clone(),
                        reason,
                        trace,
                    )
                    .await?
            {
                drop(turn);
                if self.binding.decision_alternate().is_some() {
                    alternate = Some((call_id, summary));
                    continue;
                }
                return self.run_text(call_id, request, questions, summary).await;
            }
            self.store
                .settle_decision_call(
                    &self.claim.lease,
                    call_id,
                    &result,
                    accounting,
                    trace,
                    interrupted,
                )
                .await?;
            return Ok(());
        }
    }

    async fn run_text(
        &self,
        predecessor: Uuid,
        original: &InferenceRequest,
        questions: &DecisionQuestions,
        reason: String,
    ) -> Result<(), StoreError> {
        let admitted = if self.binding.is_work_dispatch() {
            admit_dispatch_text(
                self.pool,
                self.encryption,
                &self.binding,
                self.claim,
                original,
            )
            .await
        } else {
            admit_decision_text(self.pool, self.encryption, &self.binding, self.requester).await
        };
        let (model, proof) = match admitted {
            Ok(text) => text,
            Err(error) => {
                return finish_error(self.store, self.claim, original, error, false).await;
            }
        };
        let request = match text_request(original, &self.binding, questions) {
            Ok(request) => request,
            Err(error) => {
                return finish_error(self.store, self.claim, original, error, false).await;
            }
        };
        if let Err(error) = model.driver.validate_request(&request) {
            return finish_error(self.store, self.claim, original, error, false).await;
        }
        let Some((call_id, _turn)) = self
            .reserve(
                &proof,
                &model.provider_name,
                model.provider_code.as_deref(),
                Some(predecessor),
            )
            .await?
        else {
            return Ok(());
        };
        let driver = model.driver.physical_call_for(call_id);
        let (mut result, interrupted) = self.collect(call_id, &driver, request, || driver.context_warning()).await?;
        if let Some(usage) = driver.partial_failure().and_then(|partial| partial.usage) {
            result.usage = usage;
        }
        result.prompt.clone_from(&original.prompt);
        if result.success {
            let decision = result
                .structured_output
                .take()
                .and_then(|value| value.get("selections").cloned())
                .and_then(|choices| {
                    serde_json::from_value::<BTreeMap<String, String>>(choices).ok()
                })
                .map(|choices| DecisionResult::from_text(model.model_name, choices, reason));
            match decision.filter(|decision| decision.validate(questions).is_ok()) {
                Some(decision) => {
                    let output = serde_json::to_value(decision)
                        .map_err(|_| StoreError::InvalidRequest("Invalid decision result"))?;
                    result.result = output.to_string();
                    result.metadata.insert("decision".into(), output.clone());
                    result.structured_output = Some(output);
                }
                None => result.fail(InferenceError::InvalidOutput("Invalid decision answer.")),
            }
        }
        let accounting = account_physical(&mut result, model.pricing);
        self.store
            .settle_decision_call(
                &self.claim.lease,
                call_id,
                &result,
                accounting,
                None,
                interrupted,
            )
            .await?;
        Ok(())
    }

    async fn reserve(
        &self,
        permit: &DecisionPermit,
        provider_name: &str,
        provider_code: Option<&str>,
        predecessor: Option<Uuid>,
    ) -> Result<Option<(Uuid, Ticket)>, StoreError> {
        let admission = CallAdmission {
            llm_id: permit.llm_id(),
            provider_id: permit.provider_id(),
            priority: 2,
            provider_name,
            provider_code,
            model: permit.model_name(),
            run_id: self.original.run_id,
            work_id: self.subject.map(|scope| scope.0),
            work_attempt_id: self.subject.map(|scope| scope.1),
            conversation_round_id: self.binding.process_reply_agent().map(|_| self.original.run_id),
            deep_session_id: None,
            deep_submission_id: None,
            agent_id: self
                .subject
                .map(|scope| scope.2)
                .or_else(|| self.binding.process_agent())
                .or_else(|| self.binding.process_reply_agent())
                .or_else(|| self.binding.dream_agent())
                .or_else(|| self.binding.question_scope().map(|scope|scope.0))
                .or_else(|| self.binding.memory_scope().map(|scope| scope.0))
                .or_else(|| self.binding.contact_agent()),
            purpose: &self.original.purpose,
            codex: None,
        };
        let ticket = Ticket::enqueue(
            self.pool,
            self.claim,
            self.original,
            permit.provider_id(),
            provider_code,
        )
        .await?;
        let mut controls = Controls::new(self.pool, self.claim, admission.work_id);
        loop {
            let control = self.store.heartbeat(&self.claim.lease).await?;
            if let Some(error) = stopped(control, self.shutdown.is_cancelled()) {
                finish_error(
                    self.store,
                    self.claim,
                    self.original,
                    error,
                    self.shutdown.is_cancelled(),
                )
                .await?;
                return Ok(None);
            }
            if !ticket.try_turn() {
                if let Some(error) = self.source_error().await {
                    finish_error(self.store, self.claim, self.original, error, false).await?;
                    return Ok(None);
                }
                controls.wait(&ticket, self.shutdown).await;
                continue;
            }
            let mut tx = self.pool.begin().await?;
            match self
                .store
                .start_decision_call_in(
                    &mut tx,
                    self.encryption,
                    &self.claim.lease,
                    &self.binding,
                    permit,
                    &admission,
                    predecessor,
                )
                .await
            {
                Ok(call) => {
                    tx.commit().await?;
                    ticket.admitted();
                    return Ok(Some((call, ticket)));
                }
                Err(StoreError::Admission(
                    failure @ (AdmissionError::ProviderCapacity | AdmissionError::BudgetBusy),
                )) => {
                    tx.rollback().await?;
                    ticket.defer(matches!(failure, AdmissionError::ProviderCapacity));
                    controls.wait(&ticket, self.shutdown).await;
                }
                Err(StoreError::Admission(admission)) => {
                    tx.rollback().await?;
                    finish_error(
                        self.store,
                        self.claim,
                        self.original,
                        admission.inference_error(),
                        false,
                    )
                    .await?;
                    return Ok(None);
                }
                Err(StoreError::Conflict(_)) => {
                    tx.rollback().await?;
                    let control = self.store.heartbeat(&self.claim.lease).await?;
                    let error = stopped(control, self.shutdown.is_cancelled()).unwrap_or(
                        InferenceError::Unavailable(
                            "The decision no longer admits a provider call.",
                        ),
                    );
                    finish_error(
                        self.store,
                        self.claim,
                        self.original,
                        error,
                        self.shutdown.is_cancelled(),
                    )
                    .await?;
                    return Ok(None);
                }
                Err(error) => return Err(error),
            }
        }
    }

    async fn collect(
        &self,
        call_id: Uuid,
        driver: &dyn InferenceDriver,
        mut request: InferenceRequest,
        warning: impl FnOnce() -> Option<ContextWarning>,
    ) -> Result<(AIResult, bool), StoreError> {
        request.deadline_seconds = Some(super::worker::call_deadline(
            self.claim,
            self.timeout_minutes,
        ));
        let cancellation = CancellationToken::new();
        let llm_id = request.llm_id;
        let mut events = InferenceFacade::physical_stream(driver, request, cancellation.clone());
        self.store.warn_context(call_id, llm_id, warning()).await;
        let mut timer = time::interval(HEARTBEAT_INTERVAL);
        timer.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut failure = None;
        let mut interrupted = false;
        loop {
            tokio::select! {
                biased;
                _ = self.shutdown.cancelled(), if !cancellation.is_cancelled() => {
                    interrupted = true;
                    cancellation.cancel();
                }
                _ = timer.tick(), if !cancellation.is_cancelled() => {
                    failure = stopped(self.store.heartbeat(&self.claim.lease).await?, false);
                    if failure.is_none() {
                        failure = self.source_error().await;
                    }
                    if failure.is_some() { cancellation.cancel(); }
                }
                event = events.next() => match event {
                    Some(PhysicalAgentEvent::Message { message }) => {
                        // Dispatcher output is private until the owner validates
                        // the complete decision. Preserve historical SQL streams.
                        if self.claim.request.get("run_file").is_none() {
                            self.store.append_message(&self.claim.lease, call_id, &message).await?;
                        }
                    }
                    Some(PhysicalAgentEvent::Result { mut result, .. }) => {
                        if failure.is_none() && !interrupted {
                            failure = self.source_error().await;
                        }
                        if let Some(error) = failure {
                            result.fail(error);
                            if self.binding.goal_agent_id().is_some() {
                                result.metadata.insert("goal_decision_source_invalid".into(), json!(true));
                            }
                        }
                        return Ok((*result, interrupted));
                    }
                    None => return Err(StoreError::Conflict("The decision executor did not provide a terminal result")),
                }
            }
        }
    }

    async fn source_error(&self) -> Option<InferenceError> {
        if self.binding.lab_run().is_some() {
            let Ok(mut tx) = self.pool.begin().await else {
                return Some(InferenceError::Storage);
            };
            let authorized = crate::app::inference::source_requests::authorize_lab(
                &mut tx,
                self.claim.lease.inference_id,
                self.original,
                &self.claim.authority,
            )
            .await;
            return match authorized {
                Ok(true) => None,
                Ok(false) => Some(InferenceError::Forbidden),
                Err(_) => Some(InferenceError::Storage),
            };
        }
        if self.binding.goal_agent_id().is_some() {
            return crate::app::inference::source_requests::TRACKING_IN_FLIGHT.emit((
                self.pool,
                self.claim.lease.inference_id,
                self.original,
                &self.claim.authority,
            )).await.expect("tracking check bound at startup")
            .err();
        }
        self.subject?;
        Turns::check_in_flight(
            self.pool,
            self.claim.lease.inference_id,
            self.original,
            &self.claim.authority,
        )
        .await
        .err()
    }
}

pub(super) fn text_request(
    original: &InferenceRequest,
    binding: &DecisionProfileBinding,
    questions: &DecisionQuestions,
) -> Result<InferenceRequest, InferenceError> {
    let llm_id = binding
        .text_fallback_llm_id()
        .ok_or(InferenceError::Forbidden)?;
    let Value::Object(context) =
        serde_json::to_value(questions).map_err(|_| InferenceError::Storage)?
    else {
        return Err(InferenceError::Storage);
    };
    let serialized = serde_json::to_string(&context).map_err(|_| InferenceError::Storage)?;
    let spec = StructuredOutputSpec::specification(
        "galaris.decision.selection/v1",
        StructuredMode::Tool,
        context,
    )?;
    let mut parameters = ModelParameters {
        temperature: Some(0.0),
        max_output_tokens: binding
            .is_work_dispatch()
            .then_some(original.parameters.max_output_tokens)
            .flatten(),
        ..Default::default()
    };
    let reasoning_effort = if binding.is_work_dispatch() {
        original
            .parameters
            .additional
            .get("reasoning_effort")
            .and_then(Value::as_str)
    } else {
        binding.reasoning_effort.as_deref()
    };
    if let Some(effort) = reasoning_effort {
        parameters
            .additional
            .insert("reasoning_effort".into(), json!(effort));
    }
    let mut request = original.clone();
    request.llm_id = llm_id;
    use super::preparation::PromptBuilder;
    request.prompt = crate::modules::Prompts::decision(&original.prompt, &serialized);
    request.output = Output::Registered { spec };
    request.parameters = parameters;
    Ok(request)
}

fn unavailable_reason(failure: &DecisionFailure) -> DecisionUnavailableReason {
    match failure {
        DecisionFailure::HttpStatus(status) => DecisionUnavailableReason::Http(status.as_u16()),
        DecisionFailure::Transport => DecisionUnavailableReason::Transport,
        DecisionFailure::InvalidResponse
        | DecisionFailure::InvalidDecision { .. } => DecisionUnavailableReason::InvalidResponse,
    }
}

fn stopped(control: ExecutionControl, shutdown: bool) -> Option<InferenceError> {
    match control {
        ExecutionControl::Expired => Some(InferenceError::Deadline),
        ExecutionControl::Running if !shutdown => None,
        _ => Some(InferenceError::Cancelled),
    }
}

async fn finish_error(
    store: &InferenceStore,
    claim: &Claim,
    request: &InferenceRequest,
    error: InferenceError,
    interrupted: bool,
) -> Result<(), StoreError> {
    let mut result = AIResult::new(request);
    result.fail(error);
    if error == InferenceError::BudgetExhausted {
        result
            .metadata
            .insert("decision_http_status".into(), json!(429));
    }
    store.finish(&claim.lease, &result, interrupted).await?;
    Ok(())
}

#[derive(Clone, Default)]
struct ProviderEvidence {
    model: Option<String>,
    upstream_request_id: Option<String>,
    usage: Option<Usage>,
    error: Option<DecisionError>,
}

struct NativeDecisionDriver {
    model: Arc<AdmittedDecisionModel>,
    evidence: Arc<Mutex<ProviderEvidence>>,
}

impl NativeDecisionDriver {
    fn new(model: Arc<AdmittedDecisionModel>) -> Self {
        Self {
            model,
            evidence: Arc::default(),
        }
    }

    fn evidence(&self) -> ProviderEvidence {
        self.evidence
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }
}

impl InferenceDriver for NativeDecisionDriver {
    fn stream(&self, request: InferenceRequest) -> DriverStream {
        let model = self.model.clone();
        let evidence = self.evidence.clone();
        Box::pin(futures_util::stream::once(async move {
            let Output::Decision { questions } = &request.output else {
                return Err(InferenceError::InvalidRequest(
                    "Expected decision questions.",
                ));
            };
            let timeout = request.deadline_seconds.map(Duration::from_secs_f64);
            match model
                .decide(&request.system_prompt, &request.prompt, questions, timeout)
                .await
            {
                Ok(response) => {
                    let usage = reported_usage(response.usage);
                    *evidence
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner()) = ProviderEvidence {
                        model: Some(response.model.clone()),
                        upstream_request_id: response.id.clone(),
                        usage: None,
                        error: None,
                    };
                    let structured_output = serde_json::to_value(DecisionResult::from(response))
                        .map_err(|_| InferenceError::Storage)?;
                    Ok(DriverEvent::Completed(Completion {
                        structured_output: Some(structured_output),
                        usage,
                        ..Default::default()
                    }))
                }
                Err(error) => {
                    let failure = match &error {
                        DecisionError::InvalidRequest(_) => {
                            InferenceError::InvalidRequest("Invalid decision questions.")
                        }
                        DecisionError::Configuration(_) => InferenceError::Unavailable(
                            "The decision provider configuration is unavailable.",
                        ),
                        DecisionError::AccessDenied(_) => InferenceError::Forbidden,
                        DecisionError::Unavailable(_) => {
                            InferenceError::Provider("The decision provider is unavailable.")
                        }
                    };
                    let mut proof = evidence
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    if let DecisionError::Unavailable(
                        DecisionFailure::InvalidDecision { evidence, .. },
                    ) = &error
                    {
                        proof.model.clone_from(&evidence.effective_model);
                        proof
                            .upstream_request_id
                            .clone_from(&evidence.upstream_request_id);
                        proof.usage = Some(reported_usage(evidence.usage));
                    }
                    proof.error = Some(error);
                    Err(failure)
                }
            }
        }))
    }
}

fn reported_usage(usage: DecisionUsage) -> Usage {
    Usage {
        input_tokens: usage.input_tokens,
        output_tokens: usage.output_tokens,
        requests: 1,
        cost: usage.cost.unwrap_or_default(),
        token_quality: if usage.input_tokens != 0 || usage.output_tokens != 0 {
            UsageQuality::Exact
        } else {
            UsageQuality::Unknown
        },
        cost_quality: if usage.cost.is_some() {
            UsageQuality::Exact
        } else {
            UsageQuality::Unknown
        },
        ..Usage::default()
    }
}
