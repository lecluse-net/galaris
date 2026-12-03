//! Exactly one typed OpenRouter Responses fallback after a definite Jev
//! failure. The stored closed selection is advice, not a tool invocation.

use std::collections::BTreeMap;

use crate::{
    responses::complete_closed_output_sse,
    standalone_responses::{account_openrouter_usage, openrouter, qualified_normal_openrouter},
    structured::OUTPUT_TOOL,
};

use super::{
    ChoiceAnswer, ConversationAuthorizer, ConversationKind, ConversationScope, Decision, Error,
    Failure, Identity, MAX_RESPONSE_BYTES, PURPOSE, Physical, Questions, Request, Row, Settings,
    Slot, Tx, Url, Value, digest, header, internal_contact_catalog, json, physical_stage,
    post_once, query, query_scalar, settle_standalone_call, slot_id_for,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const SOURCE: &str = "standalone-chat-decision-fallback/v1";
const COMPLETED: &str = "decision_text_fallback_completed";
const MODEL: &str = openrouter::MODEL;
const REMINDER: &str = "\n\nSelect exactly one criterion for each question. Return selections.\n";

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    pub profile_id: i32,
    pub model_id: i32,
    pub model_code: String,
    pub witness: [u8; 32],
}

pub struct Model {
    pub encrypted_key: String,
    binding: Binding,
    provider_id: i32,
    provider_name: String,
    endpoint: String,
    rates: [Option<f64>; 3],
}

impl Model {
    pub fn binding(&self) -> &Binding {
        &self.binding
    }
}

pub async fn model(tx: &mut Tx<'_>, profile_id: i32, lock: bool) -> Result<Option<Model>, Error> {
    let row = query(&format!(
        "SELECT l.id,l.code,l.service_capabilities,l.cost_per_input_token,l.cost_per_cached_input_token,
                l.cost_per_output_token,p.id AS provider,p.name,p.base_url,p.api_key
           FROM public.llm_profiles f JOIN public.llms l ON l.id=f.text_low_llm_id
           JOIN public.llm_providers p ON p.id=l.llm_provider_id
          WHERE f.id=$1 AND f.decision_fallback_policy='text_on_failure'
            AND l.llm_name=$2 AND f.text_low_reasoning_effort=$3 AND l.deleted_at IS NULL
            AND l.resource_type='model' AND l.service_capabilities @> '[\"chat\"]'::jsonb
            AND l.primary_capability IN ('chat','vision') AND l.input_text AND l.output_text
            AND NOT l.is_subscription
            AND p.catalog_code='openrouter' AND p.provider_type='openai_compatible'
            AND p.is_active AND p.deleted_at IS NULL AND p.user_id IS NULL
            AND p.oauth_credentials IS NULL AND p.configuration='{{}}'::jsonb AND p.api_key IS NOT NULL {}",
        if lock { "FOR NO KEY UPDATE OF p FOR SHARE OF f,l" } else { "" },
    )).bind(profile_id).bind(MODEL).bind(openrouter::EFFORT).fetch_optional(&mut **tx).await?;
    let Some(row) = row else { return Ok(None) };
    let base: &str = row.try_get("base_url")?;
    if !qualified_normal_openrouter(base, MODEL, Some(openrouter::EFFORT)) {
        return Ok(None);
    }
    let Some(endpoint) = Url::parse(base)
        .ok()
        .and_then(|base| base.join("/api/v1/responses").ok())
        .map(|url| url.to_string())
    else {
        return Ok(None);
    };
    let model_id: i32 = row.try_get("id")?;
    let model_code: String = row.try_get("code")?;
    let provider_id: i32 = row.try_get("provider")?;
    let provider_name: String = row.try_get("name")?;
    let encrypted_key: String = row.try_get("api_key")?;
    let rates = [
        row.try_get("cost_per_input_token")?,
        row.try_get("cost_per_cached_input_token")?,
        row.try_get("cost_per_output_token")?,
    ];
    let capabilities: Value = row.try_get("service_capabilities")?;
    let witness = Sha256::digest(
        json!([
            profile_id,
            model_id,
            model_code,
            MODEL,
            provider_id,
            provider_name,
            endpoint,
            encrypted_key,
            rates,
            capabilities,
            openrouter::EFFORT,
        ])
        .to_string(),
    )
    .into();
    Ok(Some(Model {
        encrypted_key,
        provider_id,
        provider_name,
        endpoint,
        rates,
        binding: Binding {
            profile_id,
            model_id,
            model_code,
            witness,
        },
    }))
}

pub fn slot_id(round: &str) -> String {
    slot_id_for(SOURCE, round)
}

fn body(request: &Request) -> Option<Value> {
    let questions = request.body()?.get("questions")?.to_string();
    let prompt = format!("{}{REMINDER}{questions}", request.prompt);
    // The historical structured call does not inherit the low lane's text
    // reasoning effort. That configured effort qualifies the selected lane,
    // but no reasoning override goes on this wire or into the physical audit.
    Some(json!({
        "model":MODEL,
        "input":[{"role":"system","content":request.system_prompt},{"role":"user","content":prompt}],
        "parallel_tool_calls":false,"store":false,"stream":true,"temperature":0.0,"max_output_tokens":256,
        "tool_choice":{"name":OUTPUT_TOOL,"type":"function"},
        "tools":[{"name":OUTPUT_TOOL,"type":"function","strict":false,"parameters":{
            "title":"DecisionSelection","type":"object","additionalProperties":false,
            "properties":{"selections":{"title":"Selections","type":"object","additionalProperties":{"type":"string"}}},
            "required":["selections"],
        }}],
    }))
}

fn binding_digest(binding: &Binding) -> String {
    digest(json!(binding))
}

fn intent_digest(phase: &[u8; 32], body: &Value, primary: &super::Binding, cause: &str) -> String {
    digest(json!([phase, body, primary, cause]))
}

async fn primary_cause(
    tx: &mut Tx<'_>,
    round: &str,
    agent: i32,
    requester: i32,
    primary: &super::Binding,
    phase: &[u8; 32],
    request: &Request,
) -> Result<Option<String>, Error> {
    if !primary.allow_text_fallback {
        return Ok(None);
    }
    let receipt = super::receipt(tx, round, agent, requester, primary, phase, request).await?;
    if !matches!(
        receipt,
        super::Receipt::Failed {
            failure: Failure::ProviderRejected | Failure::InvalidResponse,
            ..
        }
    ) {
        return Ok(None);
    }
    let Some(call) = super::physical(tx, round).await? else {
        return Ok(None);
    };
    let reason: Option<String> = call.row.try_get("error")?;
    Ok(reason.filter(|reason| !reason.is_empty() && reason.len() <= 200))
}

async fn physical(tx: &mut Tx<'_>, round: &str) -> Result<Option<Physical>, Error> {
    physical_stage(tx, round, SOURCE, MODEL, true).await
}

async fn occupied(tx: &mut Tx<'_>, round: &str) -> Result<bool, Error> {
    query_scalar(
        "SELECT EXISTS(SELECT FROM public.llm_calls WHERE id=$1::text::uuid OR
         (conversation_round_id=$2::text::uuid AND purpose=$3 AND id<>$4::text::uuid))",
    )
    .bind(slot_id(round))
    .bind(round)
    .bind(PURPOSE)
    .bind(super::slot_id(round))
    .fetch_one(&mut **tx)
    .await
}

fn matches(call: &Physical, agent: i32, requester: i32, binding: &Binding) -> Result<bool, Error> {
    Ok(call.bound
        && call.row.try_get::<Option<i32>, _>("agent_id")? == Some(agent)
        && call.row.try_get::<Option<i32>, _>("requester_user_id")? == Some(requester)
        && call.row.try_get::<Option<i32>, _>("llm_id")? == Some(binding.model_id)
        && call.row.try_get::<Option<i32>, _>("fallback_profile_id")? == Some(binding.profile_id)
        && call
            .row
            .try_get::<&str, _>("correlation_ref")?
            .split(':')
            .nth(2)
            == Some(binding_digest(binding).as_str()))
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Selection {
    selections: BTreeMap<String, String>,
}

impl Selection {
    fn decision(&self, questions: &Questions) -> Option<Decision> {
        if !self.selections.keys().eq(questions.keys()) {
            return None;
        }
        let answers = self
            .selections
            .iter()
            .map(|(key, choice)| {
                questions[key]
                    .criteria
                    .contains_key(choice)
                    .then(|| (key.clone(), ChoiceAnswer::selected(choice.clone())))
            })
            .collect::<Option<_>>()?;
        Some(Decision {
            answers,
            model: MODEL.into(),
        })
    }
}

pub struct FallbackDecision {
    pub decision: Decision,
    pub fallback_reason: String,
}

impl FallbackDecision {
    pub fn projection(&self) -> Value {
        let mut projection = self.decision.projection();
        projection["source"] = json!("text");
        projection["fallback_reason"] = json!(self.fallback_reason);
        projection
    }
}

pub enum Receipt {
    Absent,
    Running,
    Complete {
        decision: FallbackDecision,
        cost: f64,
        usage: Value,
    },
    Failed {
        failure: Failure,
        cost: f64,
        usage: Value,
    },
    Unusable,
}

pub async fn receipt(
    tx: &mut Tx<'_>,
    round: &str,
    agent: i32,
    requester: i32,
    binding: &Binding,
    primary: &super::Binding,
    phase: &[u8; 32],
    request: &Request,
) -> Result<Receipt, Error> {
    let Some(cause) = primary_cause(tx, round, agent, requester, primary, phase, request).await?
    else {
        return Ok(Receipt::Unusable);
    };
    let Some(call) = physical(tx, round).await? else {
        return Ok(if occupied(tx, round).await? {
            Receipt::Unusable
        } else {
            Receipt::Absent
        });
    };
    let Some(body) = body(request) else {
        return Ok(Receipt::Unusable);
    };
    if binding.profile_id != primary.profile_id
        || !matches(&call, agent, requester, binding)?
        || call.row.try_get::<Option<i32>, _>("fallback_from_llm_id")? != Some(primary.model_id)
        || call.row.try_get::<Option<&str>, _>("fallback_reason")? != Some(cause.as_str())
        || call
            .row
            .try_get::<&str, _>("correlation_ref")?
            .split(':')
            .nth(3)
            != Some(intent_digest(phase, &body, primary, &cause).as_str())
        || call.row.try_get::<&str, _>("prompt")?
            != body["input"][1]["content"].as_str().unwrap_or_default()
        || call.row.try_get::<&str, _>("system_prompt")? != request.system_prompt.as_str()
        || call.row.try_get::<Value, _>("request_messages")? != body["input"]
    {
        return Ok(Receipt::Unusable);
    }
    let status: &str = call.row.try_get("status")?;
    if status == "running" {
        return Ok(Receipt::Running);
    }
    let (cost, usage) = (call.row.try_get("cost")?, call.row.try_get("usage")?);
    let reason: Option<&str> = call.row.try_get("finish_reason")?;
    if status != "completed" {
        return Ok(
            Failure::parse(reason, status).map_or(Receipt::Unusable, |failure| Receipt::Failed {
                failure,
                cost,
                usage,
            }),
        );
    }
    let raw: &str = call.row.try_get("response_text")?;
    if reason != Some(COMPLETED)
        || call.row.try_get::<&str, _>("effective_model")? != MODEL
        || call
            .row
            .try_get::<Option<&str>, _>("upstream_request_id")?
            .is_none()
    {
        return Ok(Receipt::Unusable);
    }
    Ok(serde_json::from_str::<Selection>(raw)
        .ok()
        .and_then(|value| value.decision(&request.questions))
        .map_or(Receipt::Unusable, |decision| Receipt::Complete {
            decision: FallbackDecision {
                decision,
                fallback_reason: cause,
            },
            cost,
            usage,
        }))
}

pub async fn reserve<C: ConversationAuthorizer>(
    tx: &mut Tx<'_>,
    slot: Slot<'_>,
    model: Model,
    key: &str,
    primary: &super::Binding,
    request: &Request,
) -> Result<Result<Submission, String>, Error> {
    let Some(body) = body(request) else {
        return Ok(Err("invalid Decision questions".into()));
    };
    if primary.profile_id != model.binding.profile_id {
        return Ok(Err("decision_fallback_profile_changed".into()));
    }
    let Some(cause) = primary_cause(
        tx,
        slot.round,
        slot.agent,
        slot.requester,
        primary,
        slot.phase,
        request,
    )
    .await?
    else {
        return Ok(Err("decision_fallback_not_proven".into()));
    };
    if occupied(tx, slot.round).await? {
        return Ok(Err("decision_fallback_slot_occupied".into()));
    }
    let Some(current) = self::model(tx, model.binding.profile_id, true).await? else {
        return Ok(Err("decision_fallback_model_unavailable".into()));
    };
    if current.binding != model.binding {
        return Ok(Err("decision_fallback_model_changed".into()));
    }
    let Ok(mut authorization) = header::HeaderValue::from_str(&format!("Bearer {key}")) else {
        return Ok(Err("invalid Decision API credential".into()));
    };
    if key.is_empty() {
        return Ok(Err("invalid Decision API credential".into()));
    }
    authorization.set_sensitive(true);
    let identity = Identity {
        round: slot.round.into(),
        agent: slot.agent,
        requester: slot.requester,
        model_id: model.binding.model_id,
        correlation: format!(
            "{SOURCE}:{}:{}:{}",
            slot.attempt,
            binding_digest(&model.binding),
            intent_digest(slot.phase, &body, primary, &cause)
        ),
    };
    let scope = ConversationScope {
        attempt_id: slot.attempt.into(),
        model_id: model.binding.model_id,
        model_code: model.binding.model_code,
        reasoning_effort: None,
        request_limit: Some(1),
        effective_limit: 1,
        contact_catalog: Some(internal_contact_catalog()),
        kind: ConversationKind::Round {
            audio: false,
            driver_code: "internal".into(),
        },
    };
    let admitted = super::reserve_standalone_conversation::<C>(tx, slot_id(slot.round), model.provider_id, scope, json!({
        "agent_id":slot.agent, "agent_run_id":slot.round, "conversation_round_id":slot.round,
        "llm_id":identity.model_id,"purpose":PURPOSE,"provider_code":"openrouter","provider_name":model.provider_name,
        "requested_model":MODEL,"effective_model":MODEL,"prompt":body["input"][1]["content"],
        "system_prompt":request.system_prompt,"request_messages":body["input"],"correlation_ref":identity.correlation,
        "stream":true,"is_subscription":false,"fallback_from_llm_id":primary.model_id,
        "fallback_profile_id":model.binding.profile_id,"fallback_reason":cause,
    })).await?;
    if admitted["state"] != "admitted" {
        return Ok(Err(admitted["state"]
            .as_str()
            .unwrap_or("provider_denied")
            .into()));
    }
    if admitted["requester_user_id"] != slot.requester {
        return Err(Error::Protocol(
            "Decision fallback requester changed during physical admission".into(),
        ));
    }
    Ok(Ok(Submission {
        identity,
        body,
        authorization,
        endpoint: model.endpoint,
        rates: model.rates,
        questions: request.questions.clone(),
        cause,
    }))
}

pub struct Submission {
    identity: Identity,
    body: Value,
    authorization: header::HeaderValue,
    endpoint: String,
    rates: [Option<f64>; 3],
    questions: Questions,
    cause: String,
}

pub type Completed = super::Completed;

impl Submission {
    pub async fn send(self) -> Completed {
        let receipt = match post_once(
            &self.endpoint,
            &self.authorization,
            &self.body,
            MAX_RESPONSE_BYTES,
        )
        .await
        {
            Ok(raw) => complete_closed_output_sse(&raw, OUTPUT_TOOL, MODEL).map_err(|_| {
                (
                    Failure::Ambiguous,
                    "The Decision fallback has no usable provider receipt.".into(),
                )
            }),
            Err(error) => Err(error),
        };
        let mut completed = match receipt {
            Ok((metadata, arguments)) => {
                let mut result = Completed::failure(
                    Failure::InvalidResponse,
                    "Decision fallback selections do not match the request.".into(),
                );
                result.accounting = Some(account_openrouter_usage(
                    metadata["usage"].clone(),
                    self.rates,
                ));
                result.trace.upstream_request_id = metadata["id"].as_str().map(str::to_owned);
                result.trace.effective_model = Some(MODEL.into());
                if let Some((selection, decision)) = arguments.and_then(|arguments| {
                    let selection = serde_json::from_value::<Selection>(arguments).ok()?;
                    let decision = selection.decision(&self.questions)?;
                    Some((selection, decision))
                }) {
                    let fallback = FallbackDecision {
                        decision,
                        fallback_reason: self.cause,
                    };
                    result.trace.response_text = json!(selection).to_string();
                    result.trace.raw_response = Some(fallback.projection().to_string());
                    result.trace.finish_reason = Some(COMPLETED.into());
                    result.trace.error = None;
                }
                result
            }
            Err((failure, error)) => Completed::failure(failure, error),
        };
        completed.identity = Some(self.identity);
        completed
    }
}

pub async fn record(
    tx: &mut Tx<'_>,
    settings: &Settings,
    round: &str,
    completed: Completed,
) -> Result<(), String> {
    let db = |error| settings.diagnostic(&error);
    let Some(call) = physical(tx, round).await.map_err(db)? else {
        return Err("The physical Decision fallback slot no longer exists.".into());
    };
    if !call.bound
        || call
            .row
            .try_get::<Option<i32>, _>("fallback_from_llm_id")
            .map_err(db)?
            .is_none()
        || call
            .row
            .try_get::<Option<i32>, _>("fallback_profile_id")
            .map_err(db)?
            .is_none()
        || call
            .row
            .try_get::<Option<&str>, _>("fallback_reason")
            .map_err(db)?
            .is_none()
    {
        return Err("The physical Decision fallback slot has an invalid origin.".into());
    }
    if let Some(identity) = &completed.identity {
        if identity.round != round
            || call.row.try_get::<Option<i32>, _>("agent_id").map_err(db)? != Some(identity.agent)
            || call
                .row
                .try_get::<Option<i32>, _>("requester_user_id")
                .map_err(db)?
                != Some(identity.requester)
            || call.row.try_get::<Option<i32>, _>("llm_id").map_err(db)? != Some(identity.model_id)
            || call.row.try_get::<&str, _>("correlation_ref").map_err(db)?
                != identity.correlation.as_str()
        {
            return Err("The physical Decision fallback slot changed before settlement.".into());
        }
    }
    settle_standalone_call(
        tx,
        settings,
        slot_id(round),
        completed.trace,
        completed.accounting,
        completed.interrupted,
    )
    .await
}

pub async fn reconcile_abandoned(
    tx: &mut Tx<'_>,
    settings: &Settings,
    round: &str,
    agent: i32,
    requester: i32,
    binding: &Binding,
) -> Result<(), String> {
    let db = |error| settings.diagnostic(&error);
    if let Some(call) = physical(tx, round).await.map_err(db)?
        && matches(&call, agent, requester, binding).map_err(db)?
        && call.row.try_get::<&str, _>("status").map_err(db)? == "running"
    {
        record(tx, settings, round, Completed::ambiguous()).await?;
    }
    Ok(())
}
