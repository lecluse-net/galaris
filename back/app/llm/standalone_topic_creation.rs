//! One closed, prompted Topic creation on the installed Dream text profile.
//!
//! The Dream worker owns the source, lease, publication and reauthorization.
//! These slots only reserve and settle physical provider requests.

use std::{collections::BTreeSet, time::Duration};

use galaris_database::{Error, PgRow, Postgres, Row, Settings, Transaction, query};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::{
    call_admission::reserve_standalone_topic_creation,
    call_lifecycle::{Candidate, Trace, settle_standalone_call},
    responses::{decode_complete_tool_free_sse, standalone_final_answer},
    standalone_conversation::current_chat_profile,
    structured::prompted_json,
};

use super::{Wire, account_openrouter_usage, endpoint, header, openrouter};

type Tx<'a> = Transaction<'a, Postgres>;
pub const PURPOSE: &str = "dream.topic_creation";
const SOURCE: &str = "standalone-topic-creation/v1";
const MODEL: &str = openrouter::MODEL;
const EFFORT: &str = "none";
const ACCEPTED: &str = "topic_creation_completed";
const CORRECTABLE: &str = "topic_creation_invalid_output";
const UNUSABLE: &str = "topic_creation_unusable";
const INTERRUPTED: &str = "topic_creation_interrupted";
const NO_JSON: &str =
    "Return a single result matching the requested output contract. No other tools are available.";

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
    provider: i32,
    provider_name: String,
    endpoint: String,
    rates: [Option<f64>; 3],
}

impl Model {
    pub fn binding(&self) -> &Binding {
        &self.binding
    }
}

pub async fn model(tx: &mut Tx<'_>, agent: i32, lock: bool) -> Result<Option<Model>, Error> {
    let agent_profile = query(if lock {
        "SELECT profile_id FROM public.agents WHERE id=$1 AND deleted_at IS NULL FOR SHARE"
    } else {
        "SELECT profile_id FROM public.agents WHERE id=$1 AND deleted_at IS NULL"
    })
    .bind(agent)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(agent_profile) = agent_profile else {
        return Ok(None);
    };
    let profile = match agent_profile.try_get::<Option<i32>, _>("profile_id")? {
        Some(id) => Some(id),
        None => current_chat_profile(tx, lock).await?,
    };
    let Some(profile_id) = profile else {
        return Ok(None);
    };
    let row = query(&format!(
        "SELECT l.id,l.code,l.service_capabilities,l.cost_per_input_token,l.cost_per_cached_input_token,
                l.cost_per_output_token,p.id AS provider,p.name,p.base_url,p.api_key
           FROM public.llm_profiles f JOIN public.llms l ON l.id=f.text_ultra_low_llm_id
           JOIN public.llm_providers p ON p.id=l.llm_provider_id
          WHERE f.id=$1 AND f.text_ultra_low_reasoning_effort=$3
            AND l.llm_name=$2 AND l.deleted_at IS NULL AND l.resource_type='model'
            AND l.primary_capability IN ('chat','vision') AND l.service_capabilities @> '[\"chat\"]'::jsonb
            AND l.input_text AND l.output_text AND NOT l.is_subscription
            AND p.catalog_code='openrouter' AND p.provider_type='openai_compatible'
            AND p.is_active AND p.deleted_at IS NULL AND p.user_id IS NULL
            AND p.oauth_credentials IS NULL AND p.configuration='{{}}'::jsonb AND p.api_key IS NOT NULL {}",
        if lock { "FOR NO KEY UPDATE OF p FOR SHARE OF f,l" } else { "" },
    )).bind(profile_id).bind(MODEL).bind(EFFORT).fetch_optional(&mut **tx).await?;
    let Some(row) = row else { return Ok(None) };
    let Some(endpoint) = endpoint(row.try_get("base_url")?, Wire::OpenRouterResponses) else {
        return Ok(None);
    };
    let model_id: i32 = row.try_get("id")?;
    let model_code: String = row.try_get("code")?;
    let provider: i32 = row.try_get("provider")?;
    let provider_name: String = row.try_get("name")?;
    let encrypted_key: String = row.try_get("api_key")?;
    let rates: [Option<f64>; 3] = [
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
            provider,
            provider_name,
            endpoint,
            encrypted_key,
            rates,
            capabilities,
            EFFORT,
        ])
        .to_string(),
    )
    .into();
    Ok(Some(Model {
        encrypted_key,
        binding: Binding {
            profile_id,
            model_id,
            model_code,
            witness,
        },
        provider,
        provider_name,
        endpoint,
        rates,
    }))
}

pub struct Request<'a> {
    pub prompt: &'a str,
    pub system_prompt: &'a str,
}

#[derive(Clone, Copy)]
pub struct Slot<'a> {
    pub receipt: &'a str,
    pub lease: &'a str,
    pub message: &'a str,
    pub agent: i32,
    pub requester: i32,
}

/// The concrete Dream consumer locks the exact receipt and message, validates
/// the unchanged authorized public catalogue/input and retains those locks
/// through inference reservation. LLM independently checks physical lineage.
#[allow(async_fn_in_trait)]
pub trait Authorizer {
    async fn authorize(
        tx: &mut Tx<'_>,
        slot: Slot<'_>,
        request: &Request<'_>,
    ) -> Result<bool, Error>;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Stage {
    First,
    Correction,
}

impl Stage {
    fn code(self) -> &'static str {
        match self {
            Self::First => "first",
            Self::Correction => "correction",
        }
    }
}

pub fn slot_id(receipt: &str, stage: Stage) -> String {
    let hash = format!(
        "{:x}",
        Sha256::digest(format!("{SOURCE}:{receipt}:{}", stage.code()))
    );
    format!(
        "{}-{}-{}-{}-{}",
        &hash[..8],
        &hash[8..12],
        &hash[12..16],
        &hash[16..20],
        &hash[20..32]
    )
}

fn schema() -> Value {
    // The historical schema title includes the Python class's underscore.
    json!({
        "additionalProperties":false,
        "properties":{
            "confidence":{"default":1.0,"maximum":1.0,"minimum":0.0,"title":"Confidence","type":"number"},
            "description":{"default":"","maxLength":4000,"title":"Description","type":"string"},
            "keywords":{"items":{"type":"string"},"maxItems":20,"title":"Keywords","type":"array"},
            "reason":{"default":"","maxLength":500,"title":"Reason","type":"string"},
            "title":{"maxLength":500,"minLength":1,"title":"Title","type":"string"},
        },
        "required":["title"],"title":"_TopicCreationDecision","type":"object",
    })
}

struct Correction {
    text: String,
    feedback: String,
    predecessor: String,
}

struct WireIntent {
    body: Value,
    predecessor: Option<String>,
}

fn body(request: &Request<'_>, correction: Option<&Correction>) -> WireIntent {
    let prompt = format!(
        "{}\n\nReturn a JSON object matching this schema:\n{}",
        request.prompt,
        schema()
    );
    let mut input = vec![
        json!({"role":"system","content":request.system_prompt}),
        json!({"role":"user","content":prompt}),
    ];
    if let Some(correction) = correction {
        input.push(json!({"role":"assistant","content":correction.text}));
        input.push(json!({"role":"user","content":correction.feedback}));
    }
    WireIntent {
        body: json!({"model":MODEL,"input":input,"store":false,"stream":true,"temperature":0.0,"reasoning":{"effort":EFFORT}}),
        predecessor: correction.map(|correction| correction.predecessor.clone()),
    }
}

fn strip(value: &str) -> &str {
    value.trim_matches(|c: char| c.is_whitespace() || matches!(c, '\u{1c}'..='\u{1f}'))
}

enum Output {
    Proposal(Value),
    Correctable(String),
    Unusable,
}

fn validate(text: &str) -> Output {
    let Some(Value::Object(mut object)) = prompted_json(text) else {
        return Output::Correctable(NO_JSON.into());
    };
    let mut errors = Vec::new();
    let mut normalized = serde_json::Map::new();
    for (name, min, max) in [
        ("title", 1, 500),
        ("description", 0, 4000),
        ("reason", 0, 500),
    ] {
        match object.remove(name) {
            None if min != 0 => errors.push(format!("{name}: Field required")),
            None => {
                normalized.insert(name.into(), json!(""));
            }
            Some(Value::String(value)) if value.chars().count() < min => {
                errors.push(format!(
                    "{name}: String should have at least {min} character"
                ));
            }
            Some(Value::String(value)) if value.chars().count() > max => {
                errors.push(format!(
                    "{name}: String should have at most {max} characters"
                ));
            }
            Some(Value::String(value)) => {
                normalized.insert(name.into(), json!(strip(&value)));
            }
            Some(_) => errors.push(format!("{name}: Input should be a valid string")),
        }
    }
    let mut keywords = Vec::new();
    match object.remove("keywords") {
        Some(Value::Array(values)) if values.len() <= 20 => {
            let mut seen = BTreeSet::new();
            for (index, value) in values.iter().enumerate() {
                if let Some(value) = value.as_str() {
                    let keyword: String = strip(value).chars().take(80).collect();
                    if !keyword.is_empty() && seen.insert(keyword.clone()) {
                        keywords.push(keyword);
                    }
                } else {
                    errors.push(format!("keywords.{index}: Input should be a valid string"));
                }
            }
        }
        Some(Value::Array(values)) => errors.push(format!(
            "keywords: List should have at most 20 items after validation, not {}",
            values.len()
        )),
        Some(_) => errors.push("keywords: Input should be a valid list".into()),
        None => {}
    }
    normalized.insert("keywords".into(), json!(keywords));
    let confidence = match object.remove("confidence") {
        None => Some(1.0),
        Some(Value::Bool(value)) => Some(if value { 1.0 } else { 0.0 }),
        Some(Value::String(value)) => strip(&value).parse::<f64>().ok(),
        Some(value) => value.as_f64(),
    };
    match confidence {
        Some(value) if (0.0..=1.0).contains(&value) => {
            normalized.insert("confidence".into(), json!(value));
        }
        Some(value) if value > 1.0 => {
            errors.push("confidence: Input should be less than or equal to 1".into())
        }
        Some(_) => errors.push("confidence: Input should be greater than or equal to 0".into()),
        None => errors.push("confidence: Input should be a valid number".into()),
    }
    if object.keys().any(|name| name.contains('\0')) {
        return Output::Unusable;
    }
    errors.extend(
        object
            .keys()
            .map(|name| format!("{name}: Extra inputs are not permitted")),
    );
    if !errors.is_empty() {
        return Output::Correctable(
            errors
                .into_iter()
                .take(16)
                .collect::<Vec<_>>()
                .join("\n")
                .chars()
                .take(2000)
                .collect(),
        );
    }
    let value = Value::Object(normalized);
    // The historical TopicClassification prohibits a blank normalized title
    // after provider-level validation. Reject it, but do not open a new call.
    if value["title"] == "" || value.to_string().contains("\\u0000") {
        Output::Unusable
    } else {
        Output::Proposal(value)
    }
}

fn canonical_uuid(value: &str) -> bool {
    value.len() == 36
        && value.bytes().enumerate().all(|(index, byte)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                byte == b'-'
            } else {
                byte.is_ascii_digit() || matches!(byte, b'a'..=b'f')
            }
        })
}

fn correlation(
    slot: Slot<'_>,
    lease: &str,
    stage: Stage,
    binding: &Binding,
    wire: &WireIntent,
) -> String {
    let witness = Sha256::digest(
        json!([
            slot.receipt,
            lease,
            stage.code(),
            slot.message,
            slot.agent,
            slot.requester,
            binding,
            wire.body,
            wire.predecessor,
        ])
        .to_string(),
    );
    format!(
        "dream-receipt:{}:{SOURCE}:{lease}:{witness:x}",
        slot.receipt
    )
}

struct Physical {
    stage: Stage,
    row: PgRow,
}

async fn physical(tx: &mut Tx<'_>, slot: Slot<'_>) -> Result<Result<Vec<Physical>, ()>, Error> {
    let first = slot_id(slot.receipt, Stage::First);
    let correction = slot_id(slot.receipt, Stage::Correction);
    let rows = query(
        "SELECT c.id::text AS call_id,c.correlation_ref,c.agent_id,c.llm_id,c.user_id,c.requester_user_id,
                c.requested_model,c.effective_model,c.status,c.finish_reason,c.upstream_request_id,
                c.prompt,c.system_prompt,c.request_messages,c.response_text,c.error,c.cost,
                (c.provider_code='openrouter' AND c.purpose=$4 AND c.reasoning_effort=$5
                 AND c.task_id IS NULL AND c.agent_run_id IS NULL AND c.conversation_round_id IS NULL
                 AND c.inference_attempt_id IS NULL AND c.process_run_id IS NULL AND c.deep_session_id IS NULL
                 AND c.tool_calls='[]'::jsonb AND c.stream AND NOT c.is_subscription AND c.deleted_at IS NULL) AS bound
           FROM public.llm_calls c
          WHERE c.id IN ($1::text::uuid,$2::text::uuid) OR
                (c.correlation_ref=$3 AND c.purpose=$4)
          ORDER BY (c.id=$1::text::uuid) DESC,c.id LIMIT 3 FOR UPDATE",
    ).bind(&first).bind(&correction).bind(format!("dream-receipt:{}",slot.receipt)).bind(PURPOSE).bind(EFFORT)
        .fetch_all(&mut **tx).await?;
    let mut result = Vec::new();
    for row in rows {
        let id: &str = row.try_get("call_id")?;
        let stage = if id == first {
            Stage::First
        } else if id == correction {
            Stage::Correction
        } else {
            return Ok(Err(()));
        };
        if !row.try_get::<Option<bool>, _>("bound")?.unwrap_or(false) {
            return Ok(Err(()));
        }
        result.push(Physical { stage, row });
    }
    Ok(Ok(result))
}

enum Outcome {
    Running(String),
    Complete(Value),
    Correctable(Correction),
    Failed,
}

fn read(
    call: &Physical,
    slot: Slot<'_>,
    binding: &Binding,
    request: &Request<'_>,
    wire: &WireIntent,
) -> Result<Option<(Outcome, f64)>, Error> {
    let Some(stored) = call.row.try_get::<Option<&str>, _>("correlation_ref")? else {
        return Ok(None);
    };
    let lease = stored
        .split(':')
        .nth(3)
        .filter(|value| canonical_uuid(value));
    let Some(lease) = lease else { return Ok(None) };
    if stored != correlation(slot, lease, call.stage, binding, wire)
        || call.row.try_get::<Option<i32>, _>("agent_id")? != Some(slot.agent)
        || call.row.try_get::<Option<i32>, _>("llm_id")? != Some(binding.model_id)
        || call.row.try_get::<Option<i32>, _>("requester_user_id")? != Some(slot.requester)
        || call.row.try_get::<Option<i32>, _>("user_id")? != Some(slot.requester)
        || call.row.try_get::<&str, _>("requested_model")? != MODEL
        || call.row.try_get::<&str, _>("effective_model")? != MODEL
        || call.row.try_get::<&str, _>("prompt")? != request.prompt
        || call.row.try_get::<&str, _>("system_prompt")? != request.system_prompt
        || call.row.try_get::<Value, _>("request_messages")? != wire.body["input"]
    {
        return Ok(None);
    }
    let status: &str = call.row.try_get("status")?;
    let reason: Option<&str> = call.row.try_get("finish_reason")?;
    let cost: f64 = call.row.try_get("cost")?;
    if status == "running" {
        return Ok(Some((Outcome::Running(lease.into()), cost)));
    }
    if status == "completed" || reason == Some(CORRECTABLE) {
        let Some(upstream) = call.row.try_get::<Option<&str>, _>("upstream_request_id")? else {
            return Ok(None);
        };
        let text: String = call.row.try_get("response_text")?;
        return Ok(match (status, reason, validate(&text)) {
            ("completed", Some(ACCEPTED), Output::Proposal(value)) => {
                Some((Outcome::Complete(value), cost))
            }
            ("error", Some(CORRECTABLE), Output::Correctable(feedback))
                if call.row.try_get::<Option<&str>, _>("error")? == Some(feedback.as_str()) =>
            {
                let predecessor = format!(
                    "{:x}",
                    Sha256::digest(json!([stored, upstream, cost]).to_string())
                );
                Some((
                    Outcome::Correctable(Correction {
                        text,
                        feedback,
                        predecessor,
                    }),
                    cost,
                ))
            }
            _ => None,
        });
    }
    Ok(Some((Outcome::Failed, cost)))
}

pub enum Receipt {
    Ready(Stage),
    Running {
        stage: Stage,
        submitted_lease: String,
    },
    Complete {
        output: Value,
        cost: f64,
    },
    Failed {
        cost: f64,
    },
    Unusable,
}

enum Inspection {
    Ready(Stage, WireIntent),
    Running(Stage, String, WireIntent),
    Complete(Value, f64),
    Failed(f64),
    Unusable,
}

async fn inspect(
    tx: &mut Tx<'_>,
    slot: Slot<'_>,
    binding: &Binding,
    request: &Request<'_>,
) -> Result<Inspection, Error> {
    if !canonical_uuid(slot.receipt)
        || !canonical_uuid(slot.message)
        || !canonical_uuid(slot.lease)
        || request.prompt.trim().is_empty()
        || request.system_prompt.trim().is_empty()
        || request.prompt.contains('\0')
        || request.system_prompt.contains('\0')
    {
        return Ok(Inspection::Unusable);
    }
    let first = body(request, None);
    let Ok(calls) = physical(tx, slot).await? else {
        return Ok(Inspection::Unusable);
    };
    let [primary, rest @ ..] = calls.as_slice() else {
        return Ok(Inspection::Ready(Stage::First, first));
    };
    if primary.stage != Stage::First {
        return Ok(Inspection::Unusable);
    }
    let Some((outcome, cost)) = read(primary, slot, binding, request, &first)? else {
        return Ok(Inspection::Unusable);
    };
    let correction = match outcome {
        Outcome::Correctable(correction) => correction,
        _ if !rest.is_empty() => return Ok(Inspection::Unusable),
        Outcome::Running(lease) => return Ok(Inspection::Running(Stage::First, lease, first)),
        Outcome::Complete(output) => return Ok(Inspection::Complete(output, cost)),
        Outcome::Failed => return Ok(Inspection::Failed(cost)),
    };
    let body = body(request, Some(&correction));
    let [secondary] = rest else {
        return Ok(Inspection::Ready(Stage::Correction, body));
    };
    if secondary.stage != Stage::Correction {
        return Ok(Inspection::Unusable);
    }
    let Some((outcome, additional)) = read(secondary, slot, binding, request, &body)? else {
        return Ok(Inspection::Unusable);
    };
    Ok(match outcome {
        Outcome::Running(lease) => Inspection::Running(Stage::Correction, lease, body),
        Outcome::Complete(output) => Inspection::Complete(output, cost + additional),
        Outcome::Correctable(_) | Outcome::Failed => Inspection::Failed(cost + additional),
    })
}

/// Inspect only after the domain revalidates the requested source and lease.
/// Receipts of an older lease are inspected but never result in its re-send.
pub async fn receipt(
    tx: &mut Tx<'_>,
    slot: Slot<'_>,
    binding: &Binding,
    request: &Request<'_>,
) -> Result<Receipt, Error> {
    Ok(match inspect(tx, slot, binding, request).await? {
        Inspection::Ready(stage, _) => Receipt::Ready(stage),
        Inspection::Running(stage, submitted_lease, _) => Receipt::Running {
            stage,
            submitted_lease,
        },
        Inspection::Complete(output, cost) => Receipt::Complete { output, cost },
        Inspection::Failed(cost) => Receipt::Failed { cost },
        Inspection::Unusable => Receipt::Unusable,
    })
}

pub async fn reserve<C: Authorizer>(
    tx: &mut Tx<'_>,
    slot: Slot<'_>,
    model: Model,
    key: &str,
    request: &Request<'_>,
    timeout: Duration,
) -> Result<Result<Submission, String>, Error> {
    if !C::authorize(tx, slot, request).await? {
        return Ok(Err("topic_creation_lost_authority".into()));
    }
    let Inspection::Ready(stage, wire) = inspect(tx, slot, model.binding(), request).await? else {
        return Ok(Err("topic_creation_not_ready".into()));
    };
    let Some(current) = self::model(tx, slot.agent, true).await? else {
        return Ok(Err("topic_creation_model_unavailable".into()));
    };
    if current.binding != model.binding {
        return Ok(Err("topic_creation_model_changed".into()));
    }
    let Ok(mut authorization) = header::HeaderValue::from_str(&format!("Bearer {key}")) else {
        return Ok(Err("topic_creation_invalid_credential".into()));
    };
    if key.is_empty() || timeout.is_zero() {
        return Ok(Err("topic_creation_invalid_credential_or_deadline".into()));
    }
    authorization.set_sensitive(true);
    let correlation = correlation(slot, slot.lease, stage, model.binding(), &wire);
    let id = slot_id(slot.receipt, stage);
    let admitted = reserve_standalone_topic_creation(tx, id.clone(), model.provider, slot.message, json!({
        "agent_id":slot.agent,"llm_id":model.binding.model_id,"requester_user_id":slot.requester,"purpose":PURPOSE,
        "provider_code":"openrouter","provider_name":model.provider_name,"requested_model":MODEL,"effective_model":MODEL,
        "reasoning_effort":EFFORT,"prompt":request.prompt,"system_prompt":request.system_prompt,
        "request_messages":wire.body["input"],"correlation_ref":correlation,"stream":true,"is_subscription":false,
    })).await?;
    if admitted["state"] != "admitted" {
        return Ok(Err(admitted["state"]
            .as_str()
            .unwrap_or("provider_denied")
            .into()));
    }
    if admitted["requester_user_id"] != slot.requester || admitted["user_id"] != slot.requester {
        return Err(Error::Protocol(
            "Topic creation requester changed during physical admission".into(),
        ));
    }
    Ok(Ok(Submission {
        stage,
        id,
        correlation,
        upstream: super::Submission {
            endpoint: model.endpoint,
            authorization,
            body: wire.body,
            wire: Wire::OpenRouterResponses,
            reasoning_effort: Some(EFFORT.into()),
            model: MODEL.into(),
            rates: model.rates,
            deadline: timeout,
        },
    }))
}

pub struct Submission {
    stage: Stage,
    id: String,
    correlation: String,
    upstream: super::Submission,
}

pub struct Completed {
    id: String,
    correlation: String,
    trace: Trace,
    accounting: Option<Candidate>,
}

fn error_trace(reason: &str, message: String) -> Trace {
    Trace {
        response_text: String::new(),
        reasoning: String::new(),
        tool_calls: Vec::new(),
        finish_reason: Some(reason.into()),
        upstream_request_id: None,
        first_token_at: None,
        raw_response: None,
        error: Some(message),
        effective_model: None,
    }
}

fn decode(stream: &[u8]) -> Result<(String, Value), &'static str> {
    let (_, terminal) = decode_complete_tool_free_sse(stream)?;
    if terminal["model"] != MODEL
        || (!terminal["reasoning"]["effort"].is_null() && terminal["reasoning"]["effort"] != EFFORT)
    {
        return Err("Topic creation receipt did not match the admitted model");
    }
    let id = terminal["id"]
        .as_str()
        .filter(|id| !id.is_empty() && id.len() <= 300 && !id.contains('\0'))
        .ok_or("Topic creation receipt omitted upstream identity")?;
    let (answer, _) = standalone_final_answer(&terminal)?;
    Ok((answer, json!({"id":id,"usage":terminal["usage"]})))
}

impl Submission {
    pub fn stage(&self) -> Stage {
        self.stage
    }

    /// The caller commits the physical reservation before entering this
    /// cancellable, non-retrying provider future.
    pub async fn send(self) -> Completed {
        let mut trace = error_trace(
            UNUSABLE,
            "Topic creation did not return a usable provider receipt.".into(),
        );
        let mut accounting = None;
        if let Ok((text, receipt)) = self.upstream.receive(Some(decode)).await {
            trace.upstream_request_id = receipt["id"].as_str().map(str::to_owned);
            trace.effective_model = Some(MODEL.into());
            accounting = Some(account_openrouter_usage(
                receipt["usage"].clone(),
                self.upstream.rates,
            ));
            if !text.contains('\0') {
                match validate(&text) {
                    Output::Proposal(output) => {
                        trace.finish_reason = Some(ACCEPTED.into());
                        trace.error = None;
                        trace.raw_response = Some(output.to_string());
                    }
                    Output::Correctable(feedback) => {
                        trace.finish_reason = Some(CORRECTABLE.into());
                        trace.error = Some(feedback);
                    }
                    Output::Unusable => {}
                }
                trace.response_text = text;
            }
        }
        Completed {
            id: self.id,
            correlation: self.correlation,
            trace,
            accounting,
        }
    }
}

pub async fn record(
    tx: &mut Tx<'_>,
    settings: &Settings,
    slot: Slot<'_>,
    binding: &Binding,
    request: &Request<'_>,
    completed: Completed,
) -> Result<(), String> {
    let db = |error| settings.diagnostic(&error);
    let (stage, lease, wire) = match inspect(tx, slot, binding, request).await.map_err(db)? {
        Inspection::Running(stage, lease, wire) => (stage, lease, wire),
        Inspection::Ready(Stage::Correction, _)
            if completed.id == slot_id(slot.receipt, Stage::First) =>
        {
            return Ok(());
        }
        Inspection::Complete(..) | Inspection::Failed(_) => return Ok(()),
        Inspection::Ready(..) | Inspection::Unusable => {
            return Err("The physical Topic creation slot no longer has matching evidence.".into());
        }
    };
    if completed.id != slot_id(slot.receipt, stage)
        || completed.correlation != correlation(slot, &lease, stage, binding, &wire)
    {
        return Err("The physical Topic creation slot changed before settlement.".into());
    }
    settle_standalone_call(
        tx,
        settings,
        completed.id,
        completed.trace,
        completed.accounting,
        false,
    )
    .await
}

/// Close only an exact running slot from a former lease, or after the
/// caller has positively dropped the currently-owned local transport.
pub async fn reconcile_abandoned(
    tx: &mut Tx<'_>,
    settings: &Settings,
    slot: Slot<'_>,
    binding: &Binding,
    request: &Request<'_>,
    locally_closed: bool,
) -> Result<(), String> {
    let db = |error| settings.diagnostic(&error);
    if let Inspection::Running(stage, lease, _) =
        inspect(tx, slot, binding, request).await.map_err(db)?
        && (lease != slot.lease || locally_closed)
    {
        let trace = error_trace(
            if locally_closed {
                INTERRUPTED
            } else {
                UNUSABLE
            },
            "The Topic creation transport has no usable receipt and was not replayed.".into(),
        );
        settle_standalone_call(
            tx,
            settings,
            slot_id(slot.receipt, stage),
            trace,
            None,
            locally_closed,
        )
        .await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_typed_proposal_never_contains_an_executable_or_blank_topic() {
        let valid = "```json\n{\"title\":\" Flax \",\"keywords\":[\" yarn \",\"yarn\"]}\n```";
        let Output::Proposal(proposal) = validate(valid) else {
            panic!("expected a proposal")
        };
        assert_eq!(
            proposal,
            json!({"title":"Flax","keywords":["yarn"],"description":"","confidence":1.0,"reason":""})
        );
        assert!(matches!(validate(r#"{"title":"  "}"#), Output::Unusable));
        assert!(matches!(validate(r#"{"description":"Missing title"}"#),
            Output::Correctable(feedback) if feedback == "title: Field required"));
        assert!(matches!(
            validate(r#"{"title":"Flax","action":"create"}"#),
            Output::Correctable(_)
        ));
    }
}
