//! One OpenRouter Decision slot on the native Conversation ledger.
//! Conversation owns the candidate catalogue, lease and advisory routing.

#[path = "standalone_decision_fallback.rs"]
pub mod fallback;
#[path = "standalone_decision_wire.rs"]
mod wire;

use std::time::Duration;

use galaris_database::{Error, PgRow, Postgres, Row, Settings, Transaction, query, query_scalar};
use reqwest::{Client, Url, header, redirect::Policy};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub use wire::{ChoiceAnswer, ChoiceQuestion, Decision, Questions, Request};
use wire::{MAX_RESPONSE_BYTES, MODEL, ProviderResponse};

use crate::{
    call_admission::reserve_standalone_conversation,
    call_lifecycle::{Candidate, Trace, settle_standalone_call},
    conversation_admission::{ConversationAuthorizer, ConversationKind, ConversationScope},
    standalone_conversation::internal_contact_catalog,
    standalone_responses::account_openai_usage,
};

type Tx<'a> = Transaction<'a, Postgres>;
const SOURCE: &str = "standalone-chat-decision/v1";
const PURPOSE: &str = "agent.dispatch";
const DEADLINE: Duration = Duration::from_secs(30);

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    pub profile_id: i32,
    pub model_id: i32,
    pub model_code: String,
    pub witness: [u8; 32],
    pub allow_text_fallback: bool,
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

fn endpoint(base: &str) -> Option<String> {
    let url = Url::parse(base).ok()?;
    if !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.path().trim_end_matches('/') != "/api/v1"
    {
        return None;
    }
    let official =
        url.scheme() == "https" && url.host_str() == Some("openrouter.ai") && url.port().is_none();
    let local = url.scheme() == "http" && matches!(url.host_str(), Some("127.0.0.1" | "[::1]"));
    (official || local)
        .then(|| {
            url.join("/api/alpha/decisions")
                .ok()
                .map(|url| url.to_string())
        })
        .flatten()
}

/// Read the actually selected installed Decision model, never a text
/// companion or another provider inferred from an unavailable credential.
pub async fn model(tx: &mut Tx<'_>, profile_id: i32, lock: bool) -> Result<Option<Model>, Error> {
    let row = query(&format!(
        "SELECT l.id,l.code,l.service_capabilities,l.cost_per_input_token,l.cost_per_cached_input_token,
                l.cost_per_output_token,p.id AS provider,p.name,p.base_url,p.api_key,f.decision_fallback_policy
           FROM public.llm_profiles f JOIN public.llms l ON l.id=f.decision_llm_id
           JOIN public.llm_providers p ON p.id=l.llm_provider_id
          WHERE f.id=$1 AND f.decision_fallback_policy IN ('text_on_failure','disabled')
            AND l.llm_name=$2 AND l.deleted_at IS NULL AND l.resource_type='model'
            AND l.primary_capability='decision' AND l.service_capabilities @> '[\"decision\"]'::jsonb
            AND l.input_text AND NOT l.is_subscription
            AND p.catalog_code='openrouter' AND p.provider_type='openai_compatible'
            AND p.is_active AND p.deleted_at IS NULL AND p.user_id IS NULL
            AND p.oauth_credentials IS NULL AND p.configuration='{{}}'::jsonb AND p.api_key IS NOT NULL {}",
        if lock { "FOR NO KEY UPDATE OF p FOR SHARE OF f,l" } else { "" },
    )).bind(profile_id).bind(MODEL).fetch_optional(&mut **tx).await?;
    let Some(row) = row else { return Ok(None) };
    let Some(endpoint) = endpoint(row.try_get("base_url")?) else {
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
    let allow_text_fallback =
        row.try_get::<&str, _>("decision_fallback_policy")? == "text_on_failure";
    let witness = Sha256::digest(
        json!([
            profile_id,
            model_id,
            model_code,
            MODEL,
            provider_id,
            provider_name,
            endpoint,
            capabilities,
            encrypted_key,
            rates,
            allow_text_fallback,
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
            allow_text_fallback,
        },
    }))
}

/// The stage has a physical identity independent of its execution attempt.
pub fn slot_id(round: &str) -> String {
    slot_id_for(SOURCE, round)
}

fn slot_id_for(source: &str, round: &str) -> String {
    let hash = format!("{:x}", Sha256::digest(format!("{source}:{round}")));
    format!(
        "{}-{}-{}-{}-{}",
        &hash[..8],
        &hash[8..12],
        &hash[12..16],
        &hash[16..20],
        &hash[20..32]
    )
}

pub struct Slot<'a> {
    pub round: &'a str,
    pub attempt: &'a str,
    pub agent: i32,
    pub requester: i32,
    pub phase: &'a [u8; 32],
}

fn digest(value: Value) -> String {
    format!("{:x}", Sha256::digest(value.to_string()))
}

fn bound_digest(binding: &Binding) -> String {
    digest(json!(binding))
}
fn intent_digest(phase: &[u8; 32], body: &Value) -> String {
    digest(json!([phase, body]))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Failure {
    Access,
    ProviderRejected,
    InvalidResponse,
    Ambiguous,
    Interrupted,
}

impl Failure {
    fn reason(self) -> &'static str {
        match self {
            Self::Access => "decision_access_denied",
            Self::ProviderRejected => "decision_provider_rejected",
            Self::InvalidResponse => "decision_invalid_response",
            Self::Ambiguous => "decision_ambiguous",
            Self::Interrupted => "decision_interrupted",
        }
    }
    fn parse(reason: Option<&str>, status: &str) -> Option<Self> {
        let failures: &[Self] = match status {
            "error" | "failed" => &[
                Self::Access,
                Self::ProviderRejected,
                Self::InvalidResponse,
                Self::Ambiguous,
            ],
            "cancelled" => &[Self::Interrupted],
            _ => &[],
        };
        failures
            .iter()
            .copied()
            .find(|failure| reason == Some(failure.reason()))
    }
}

pub enum Receipt {
    Absent,
    Running,
    Complete {
        decision: Decision,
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

struct Physical {
    row: PgRow,
    bound: bool,
}

async fn physical(tx: &mut Tx<'_>, round: &str) -> Result<Option<Physical>, Error> {
    physical_stage(tx, round, SOURCE, MODEL, false).await
}

async fn physical_stage(
    tx: &mut Tx<'_>,
    round: &str,
    source: &str,
    model: &str,
    stream: bool,
) -> Result<Option<Physical>, Error> {
    let row = query(
        "SELECT c.agent_id,c.requester_user_id,c.llm_id,c.correlation_ref,c.status,c.finish_reason,
                c.response_text,c.upstream_request_id,c.effective_model,c.cost,c.prompt,c.system_prompt,c.request_messages,
                c.error,c.fallback_reason,c.fallback_from_llm_id,c.fallback_profile_id,
                jsonb_build_object('requests',1,'input_tokens',c.input_tokens,'output_tokens',c.output_tokens,
                    'cache_read_tokens',c.cache_read_tokens,'cache_write_tokens',c.cache_write_tokens,
                    'reasoning_tokens',c.reasoning_tokens,'cost',c.cost,
                    'token_quality',CASE WHEN c.usage ?& array['input_tokens','output_tokens'] THEN 'exact' ELSE 'unknown' END,
                    'cost_quality',CASE c.usage#>>'{_galaris_cost,source}' WHEN 'provider' THEN 'exact'
                       WHEN 'pricing' THEN 'estimated' ELSE 'unknown' END) AS usage,
                coalesce(c.conversation_round_id=r.id AND c.agent_run_id=r.id AND c.requester_user_id=r.requester_user_id
                    AND r.driver_code='internal' AND NOT r.response_only AND r.voice_session_id IS NULL
                    AND a.id IS NOT NULL AND c.purpose=$3 AND c.provider_code='openrouter' AND c.requested_model=$4
                    AND split_part(c.correlation_ref,':',1)=$5
                    AND split_part(c.correlation_ref,':',3) ~ '^[0-9a-f]{64}$'
                    AND split_part(c.correlation_ref,':',4) ~ '^[0-9a-f]{64}$'
                    AND length(c.correlation_ref)=length($5::text)+length(a.id::text)+64+64+3
                    AND c.deleted_at IS NULL AND c.stream=$6 AND NOT c.is_subscription
                    AND c.tool_calls='[]'::jsonb AND c.reasoning_effort IS NULL,false) AS bound
         FROM public.llm_calls c
         LEFT JOIN public.conversation_rounds r ON r.id=$2::text::uuid
         LEFT JOIN public.conversation_round_attempts a
              ON a.round_id=r.id AND a.id::text=split_part(c.correlation_ref,':',2)
         WHERE c.id=$1::text::uuid FOR UPDATE OF c",
    ).bind(slot_id_for(source, round)).bind(round).bind(PURPOSE).bind(model).bind(source).bind(stream)
        .fetch_optional(&mut **tx).await?;
    row.map(|row| {
        Ok(Physical {
            bound: row.try_get("bound")?,
            row,
        })
    })
    .transpose()
}

impl Physical {
    fn matches(&self, agent: i32, requester: i32, binding: &Binding) -> Result<bool, Error> {
        if !self.bound {
            return Ok(false);
        }
        let correlation: &str = self.row.try_get("correlation_ref")?;
        Ok(
            self.row.try_get::<Option<i32>, _>("agent_id")? == Some(agent)
                && self.row.try_get::<Option<i32>, _>("requester_user_id")? == Some(requester)
                && self.row.try_get::<Option<i32>, _>("llm_id")? == Some(binding.model_id)
                && correlation.split(':').nth(2) == Some(bound_digest(binding).as_str()),
        )
    }
}

async fn occupied(tx: &mut Tx<'_>, round: &str) -> Result<bool, Error> {
    query_scalar(
        "SELECT EXISTS(SELECT FROM public.llm_calls
            WHERE id=$1::text::uuid OR (conversation_round_id=$2::text::uuid AND purpose=$3))",
    )
    .bind(slot_id(round))
    .bind(round)
    .bind(PURPOSE)
    .fetch_one(&mut **tx)
    .await
}

/// An exact durable singleton holding the original model and request, not
/// a lookup of the provider's current availability under the new lease.
pub async fn receipt(
    tx: &mut Tx<'_>,
    round: &str,
    agent: i32,
    requester: i32,
    binding: &Binding,
    phase: &[u8; 32],
    request: &Request,
) -> Result<Receipt, Error> {
    let Some(call) = physical(tx, round).await? else {
        return Ok(if occupied(tx, round).await? {
            Receipt::Unusable
        } else {
            Receipt::Absent
        });
    };
    let Some(body) = request.body() else {
        return Ok(Receipt::Unusable);
    };
    if !call.matches(agent, requester, binding)?
        || call
            .row
            .try_get::<&str, _>("correlation_ref")?
            .split(':')
            .nth(3)
            != Some(intent_digest(phase, &body).as_str())
        || call.row.try_get::<&str, _>("prompt")? != request.prompt.as_str()
        || call.row.try_get::<&str, _>("system_prompt")? != request.system_prompt.as_str()
        || call.row.try_get::<Value, _>("request_messages")? != request.messages()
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
    let Some(response) = ProviderResponse::read(raw.as_bytes()) else {
        return Ok(Receipt::Unusable);
    };
    if reason != Some("decision_completed")
        || response.model != call.row.try_get::<&str, _>("effective_model")?
        || response.id.as_deref() != call.row.try_get::<Option<&str>, _>("upstream_request_id")?
    {
        return Ok(Receipt::Unusable);
    }
    Ok(response
        .decision(&request.questions)
        .map_or(Receipt::Unusable, |decision| Receipt::Complete {
            decision,
            cost,
            usage,
        }))
}

pub async fn reserve<C: ConversationAuthorizer>(
    tx: &mut Tx<'_>,
    slot: Slot<'_>,
    model: Model,
    key: &str,
    request: &Request,
) -> Result<Result<Submission, String>, Error> {
    let Some(body) = request.body() else {
        return Ok(Err("invalid Decision questions".into()));
    };
    if occupied(tx, slot.round).await? {
        return Ok(Err("decision_slot_occupied".into()));
    }
    let Some(current) = self::model(tx, model.binding.profile_id, true).await? else {
        return Ok(Err("decision_model_unavailable".into()));
    };
    if current.binding != model.binding {
        return Ok(Err("decision_model_changed".into()));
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
            bound_digest(&model.binding),
            intent_digest(slot.phase, &body)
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
    let result = reserve_standalone_conversation::<C>(tx, slot_id(slot.round), model.provider_id, scope, json!({
        "agent_id":slot.agent, "agent_run_id":slot.round, "conversation_round_id":slot.round,
        "llm_id":identity.model_id,"purpose":PURPOSE,"provider_code":"openrouter","provider_name":model.provider_name,
        "requested_model":MODEL,"effective_model":MODEL,"prompt":request.prompt,"system_prompt":request.system_prompt,
        "request_messages":request.messages(),"correlation_ref":identity.correlation,"stream":false,"is_subscription":false,
    })).await?;
    if result["state"] != "admitted" {
        return Ok(Err(result["state"]
            .as_str()
            .unwrap_or("provider_denied")
            .into()));
    }
    if result["requester_user_id"] != slot.requester {
        return Err(Error::Protocol(
            "Decision stage requester changed during physical admission".into(),
        ));
    }
    Ok(Ok(Submission {
        identity,
        body,
        authorization,
        endpoint: model.endpoint,
        rates: model.rates,
        questions: request.questions.clone(),
    }))
}

struct Identity {
    round: String,
    agent: i32,
    requester: i32,
    model_id: i32,
    correlation: String,
}

pub struct Submission {
    identity: Identity,
    body: Value,
    authorization: header::HeaderValue,
    endpoint: String,
    rates: [Option<f64>; 3],
    questions: Questions,
}

impl Submission {
    /// Called only after the stage/permit reservation commits. Dropping this
    /// future drops the owned local connection without another submission.
    pub async fn send(self) -> Completed {
        let mut completed = match self.receive().await {
            Ok(response) => Completed::response(response, &self.questions, self.rates),
            Err((failure, error)) => Completed::failure(failure, error),
        };
        completed.identity = Some(self.identity);
        completed
    }

    async fn receive(&self) -> Result<ProviderResponse, (Failure, String)> {
        let body = post_once(
            &self.endpoint,
            &self.authorization,
            &self.body,
            MAX_RESPONSE_BYTES,
        )
        .await?;
        ProviderResponse::read(&body).ok_or_else(|| {
            (
                Failure::InvalidResponse,
                "Decision provider failed: ValidationError.".into(),
            )
        })
    }
}

async fn post_once(
    endpoint: &str,
    authorization: &header::HeaderValue,
    body: &Value,
    limit: usize,
) -> Result<Vec<u8>, (Failure, String)> {
    let transport = || {
        (
            Failure::Ambiguous,
            "The Decision request has no usable provider receipt.".into(),
        )
    };
    let client = Client::builder()
        .http1_only()
        .pool_max_idle_per_host(0)
        .no_proxy()
        .connect_timeout(Duration::from_secs(10))
        .timeout(DEADLINE)
        .redirect(Policy::none())
        .retry(reqwest::retry::never())
        .build()
        .map_err(|_| transport())?;
    let mut response = client
        .post(endpoint)
        .header(header::CONNECTION, "close")
        .header(header::AUTHORIZATION, authorization.clone())
        .json(body)
        .send()
        .await
        .map_err(|_| transport())?;
    let status = response.status();
    if !status.is_success() {
        let code = status.as_u16();
        return Err(match code {
            401 | 403 => (
                Failure::Access,
                format!("Decision provider refused access (HTTP {code})."),
            ),
            402 => (
                Failure::Access,
                "Decision provider budget is exhausted (HTTP 402).".into(),
            ),
            _ => (
                Failure::ProviderRejected,
                format!("Decision provider returned HTTP {code}."),
            ),
        });
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| transport())? {
        if chunk.len() > limit.saturating_sub(body.len()) {
            return Err(transport());
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

pub struct Completed {
    identity: Option<Identity>,
    trace: Trace,
    accounting: Option<Candidate>,
    interrupted: bool,
}

impl Completed {
    fn failure(failure: Failure, error: String) -> Self {
        Self {
            identity: None,
            accounting: None,
            interrupted: failure == Failure::Interrupted,
            trace: Trace {
                finish_reason: Some(failure.reason().into()),
                error: Some(error),
                first_token_at: None,
                response_text: String::new(),
                reasoning: String::new(),
                tool_calls: Vec::new(),
                upstream_request_id: None,
                raw_response: None,
                effective_model: None,
            },
        }
    }
    pub fn ambiguous() -> Self {
        Self::failure(
            Failure::Ambiguous,
            "The submitted Decision lacks a usable receipt and was not replayed.".into(),
        )
    }
    pub fn interrupted() -> Self {
        Self::failure(
            Failure::Interrupted,
            "The Decision transport closed locally.".into(),
        )
    }
    fn response(
        response: ProviderResponse,
        questions: &Questions,
        rates: [Option<f64>; 3],
    ) -> Self {
        // A structurally valid but semantically unusable choice can still
        // have been charged. Decode and preserve its reported usage first.
        let decision = response.validate(questions);
        let mut usage = json!({
            "input_tokens":response.usage.input_tokens,"output_tokens":response.usage.output_tokens,
        });
        if let Some(cost) = response.usage.cost {
            usage["cost"] = json!(cost);
        }
        let accounting = account_openai_usage(usage, rates);
        let mut completed = Self::failure(
            Failure::InvalidResponse,
            decision.as_ref().err().copied().unwrap_or_default().into(),
        );
        completed.accounting = Some(accounting);
        completed.trace.response_text = json!(&response).to_string();
        completed.trace.effective_model = Some(response.model);
        completed.trace.upstream_request_id = response.id;
        if let Ok(decision) = decision {
            completed.trace.error = None;
            completed.trace.finish_reason = Some("decision_completed".into());
            completed.trace.raw_response = Some(decision.projection().to_string());
        }
        completed
    }
}

pub async fn record(
    tx: &mut Tx<'_>,
    settings: &Settings,
    round: &str,
    completed: Completed,
) -> Result<(), String> {
    let Some(call) = physical(tx, round)
        .await
        .map_err(|error| settings.diagnostic(&error))?
    else {
        return Err("The physical Decision slot no longer exists.".into());
    };
    if !call.bound {
        return Err("The physical Decision slot has an invalid origin.".into());
    }
    let matches = |identity: &Identity| -> Result<bool, Error> {
        Ok(identity.round == round
            && call.row.try_get::<Option<i32>, _>("agent_id")? == Some(identity.agent)
            && call.row.try_get::<Option<i32>, _>("requester_user_id")? == Some(identity.requester)
            && call.row.try_get::<Option<i32>, _>("llm_id")? == Some(identity.model_id)
            && call.row.try_get::<&str, _>("correlation_ref")? == identity.correlation.as_str())
    };
    if let Some(identity) = &completed.identity
        && !matches(identity).map_err(|error| settings.diagnostic(&error))?
    {
        return Err("The physical Decision slot changed before settlement.".into());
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

/// Recovery without a currently authorized prompt may release only an exact
/// owned running permit, never read advice or issue another request.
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
        && call.matches(agent, requester, binding).map_err(db)?
        && call.row.try_get::<&str, _>("status").map_err(db)? == "running"
    {
        record(tx, settings, round, Completed::ambiguous()).await?;
    }
    Ok(())
}
