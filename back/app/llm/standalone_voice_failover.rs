//! Two physical slots for the one qualified Mistral to OpenAI Voice route.

use galaris_database::{Error, Row, query};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{DEADLINE, Model, Receipt, Slot, Tx, VOICE_PURPOSE, internal_contact_catalog};
use crate::{
    call_admission::reserve_standalone_conversation,
    conversation_admission::{ConversationAuthorizer, ConversationKind, ConversationScope},
    standalone_responses::{Completed, Submission, VOICE_MISTRAL_503, plain_conversation_submission, plain_voice_mistral_submission},
};

const PRIMARY: &str = "standalone-voice/mistral-v1:primary:";
const SECONDARY: &str = "standalone-voice/mistral-v1:secondary:";
const PROOF: &str = "voice_failover_v1";
pub(super) const MISTRAL: &str = "mistral-small-2603";
pub(super) const OPENAI: &str = "gpt-4.1-mini";

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Route {
    pub primary_id: i32,
    pub primary_code: String,
    pub secondary_id: i32,
    pub secondary_code: String,
    pub secondary_profile: i32,
    fingerprint: String,
}

impl Route {
    pub(super) fn freeze(primary_profile: i32, primary: &Model, profile: i32, secondary: &Model) -> Self {
        // Include credential *ciphertext* in the digest so key rotation changes
        // the route. Neither plaintext nor ciphertext becomes journal data.
        fn witness(model: &Model) -> Value {
            json!([model.id, model.code, model.name, model.provider_id, model.base_url, model.rates, model.encrypted_key])
        }
        let payload = json!(["voice-failover/v1", primary_profile, witness(primary), profile, witness(secondary)]);
        Self {
            primary_id: primary.id, primary_code: primary.code.clone(), secondary_id: secondary.id,
            secondary_code: secondary.code.clone(), secondary_profile: profile,
            fingerprint: format!("{:x}", Sha256::digest(payload.to_string().as_bytes())),
        }
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum Stage { Initial, Secondary }

impl Stage {
    fn id(self, round: &str) -> String {
        if self == Self::Initial { return round.to_owned(); }
        let hash = format!("{:x}", Sha256::digest(format!("{SECONDARY}{round}").as_bytes()));
        format!("{}-{}-{}-{}-{}", &hash[..8], &hash[8..12], &hash[12..16], &hash[16..20], &hash[20..32])
    }
}

#[derive(Clone, Copy)]
pub struct Owner<'a> {
    pub round: &'a str,
    pub session: &'a str,
    pub agent: i32,
    pub requester: i32,
}

pub struct Rejection {
    pub route: Route,
    pub attempt: String,
    pub prompt: String,
    pub instructions: String,
    pub history: Value,
}

struct Physical {
    status: String,
    marker: Option<String>,
    upstream: Option<String>,
    text: String,
    prompt: String,
    instructions: String,
    history: Value,
    usage: Value,
    cost: f64,
    attempt: String,
    request_limit: i64,
    model: i32,
    model_code: String,
}

enum Found { Missing, Unusable, Bound(Box<Physical>) }

/// No receipt is used across a call, session, requester, attempt, or provider.
async fn physical(tx: &mut Tx<'_>, owner: Owner<'_>, stage: Stage, primary: Option<&Rejection>) -> Result<Found, Error> {
    let source = if stage == Stage::Initial { PRIMARY } else { SECONDARY };
    let (catalog, expected_model) = if stage == Stage::Initial { ("mistral", MISTRAL) } else { ("openai-api", OPENAI) };
    let row = query(
        "SELECT c.status,c.finish_reason,c.upstream_request_id,c.response_text,c.prompt,c.system_prompt,
                c.request_messages,c.cost,c.llm_id,a.id::text AS attempt,a.inference_admission AS binding,
                jsonb_build_object('input_tokens',c.input_tokens,'output_tokens',c.output_tokens,
                    'cache_read_tokens',c.cache_read_tokens,'cache_write_tokens',c.cache_write_tokens,
                    'reasoning_tokens',c.reasoning_tokens,'cost',c.cost,
                    'token_quality',CASE WHEN c.usage ?& array['input_tokens','output_tokens'] THEN 'exact' ELSE 'unknown' END,
                    'cost_quality',CASE c.usage#>>'{_galaris_cost,source}' WHEN 'provider' THEN 'exact'
                      WHEN 'pricing' THEN 'estimated' ELSE 'unknown' END) AS usage,
                coalesce(c.conversation_round_id=$2::text::uuid AND c.agent_run_id=$2::text::uuid AND c.agent_id=$4
                    AND c.requester_user_id=$5 AND c.purpose='conversation.audio'
                    AND c.provider_code=$7 AND c.requested_model=$8 AND c.effective_model=c.requested_model
                    AND (CASE WHEN $9::int IS NULL THEN c.reasoning_effort='none' ELSE c.reasoning_effort IS NULL END)
                    AND c.fallback_from_llm_id IS NOT DISTINCT FROM $9 AND c.fallback_profile_id IS NOT DISTINCT FROM $10
                    AND c.fallback_reason IS NOT DISTINCT FROM $11 AND ($12::int IS NULL OR c.llm_id=$12)
                    AND ($13::text IS NULL OR a.id=$13::text::uuid)
                    AND a.inference_admission->'tool_call_limit'='0'::jsonb AND c.tool_calls='[]'::jsonb
                    AND c.deleted_at IS NULL AND NOT c.is_subscription AND EXISTS (
                      SELECT FROM public.conversation_rounds r JOIN public.voice_sessions s ON s.id=r.voice_session_id
                       WHERE r.id=$2::text::uuid AND s.id=$3::text::uuid AND s.messenger_room_id=r.room_id
                         AND r.requester_user_id=$5 AND s.requester_user_id=$5),false) AS bound
         FROM public.llm_calls c LEFT JOIN public.conversation_round_attempts a
           ON a.round_id=c.conversation_round_id AND c.correlation_ref=$6 || a.id::text
         WHERE c.id=$1::text::uuid AND ($14 OR c.correlation_ref LIKE $6 || '%') FOR UPDATE OF c",
    ).bind(stage.id(owner.round)).bind(owner.round).bind(owner.session).bind(owner.agent).bind(owner.requester)
        .bind(source).bind(catalog).bind(expected_model)
        .bind(primary.map(|p| p.route.primary_id)).bind(primary.map(|p| p.route.secondary_profile))
        .bind(primary.map(|_| VOICE_MISTRAL_503)).bind(primary.map(|p| p.route.secondary_id))
        .bind(primary.map(|p| p.attempt.as_str())).bind(stage == Stage::Secondary)
        .fetch_optional(&mut **tx).await?;
    let Some(row) = row else { return Ok(Found::Missing); };
    if !row.try_get::<bool, _>("bound")? { return Ok(Found::Unusable); }
    let binding: Value = row.try_get("binding")?;
    let model: i32 = row.try_get("llm_id")?;
    let Some(model_code) = binding["model_code"].as_str() else { return Ok(Found::Unusable); };
    let Some(request_limit @ (1 | 2)) = binding["request_limit"].as_i64() else { return Ok(Found::Unusable); };
    if binding["model_id"] != json!(primary.map_or(model, |p| p.route.primary_id))
        || primary.is_some_and(|p| request_limit != 2 || model_code != p.route.primary_code)
    {
        return Ok(Found::Unusable);
    }
    Ok(Found::Bound(Box::new(Physical {
        status: row.try_get("status")?, marker: row.try_get("finish_reason")?, upstream: row.try_get("upstream_request_id")?,
        text: row.try_get("response_text")?, prompt: row.try_get("prompt")?, instructions: row.try_get("system_prompt")?,
        history: row.try_get("request_messages")?, usage: row.try_get("usage")?, cost: row.try_get("cost")?,
        attempt: row.try_get("attempt")?, request_limit, model, model_code:model_code.into(),
    })))
}

fn frozen(history: &mut Value) -> Option<Route> {
    let first = history.as_array_mut()?.first_mut()?.as_object_mut()?;
    if first.get("role")?.as_str()? != "system" { return None; }
    serde_json::from_value(first.remove(PROOF)?).ok()
}

impl Physical {
    fn rejection(mut self) -> Option<Rejection> {
        if self.status != "error" || self.marker.as_deref() != Some(VOICE_MISTRAL_503) || self.request_limit != 2
            || self.upstream.is_some() || !self.text.is_empty() || self.cost != 0.0
        {
            return None;
        }
        let route = frozen(&mut self.history)?;
        if route.primary_id != self.model || route.primary_code != self.model_code { return None; }
        Some(Rejection { route, attempt:self.attempt, prompt:self.prompt, instructions:self.instructions, history:self.history })
    }

    fn outcome(mut self, requests: u64) -> Receipt {
        match self.status.as_str() {
            "running" => Receipt::Running,
            "completed" if self.upstream.as_ref().is_some_and(|id| !id.is_empty()) && !self.text.trim().is_empty() => {
                if requests == 1 && frozen(&mut self.history).is_none() { return Receipt::Unusable; }
                self.usage["requests"] = json!(requests);
                if requests == 2 {
                    // The secondary's known values do not prove the primary was free.
                    self.usage["token_quality"] = json!("unknown");
                    self.usage["cost_quality"] = json!("unknown");
                }
                Receipt::Complete { text:self.text, prompt:self.prompt, instructions:self.instructions,
                    cost:self.cost, usage:self.usage, image:None }
            }
            _ => Receipt::Unusable,
        }
    }
}

pub async fn rejection(tx: &mut Tx<'_>, owner: Owner<'_>) -> Result<Option<Rejection>, Error> {
    let Found::Bound(primary) = physical(tx, owner, Stage::Initial, None).await? else { return Ok(None); };
    Ok(primary.rejection())
}

pub async fn secondary_absent(tx: &mut Tx<'_>, owner: Owner<'_>, proof: &Rejection) -> Result<bool, Error> {
    Ok(matches!(physical(tx, owner, Stage::Secondary, Some(proof)).await?, Found::Missing))
}

pub(super) async fn receipt(tx: &mut Tx<'_>, owner: Owner<'_>) -> Result<Option<Receipt>, Error> {
    let primary = match physical(tx, owner, Stage::Initial, None).await? {
        Found::Missing => return Ok(None),
        Found::Unusable => return Ok(Some(Receipt::Unusable)),
        Found::Bound(primary) => primary,
    };
    if primary.marker.as_deref() != Some(VOICE_MISTRAL_503) { return Ok(Some(primary.outcome(1))); }
    let Some(proof) = primary.rejection() else { return Ok(Some(Receipt::Unusable)); };
    Ok(Some(match physical(tx, owner, Stage::Secondary, Some(&proof)).await? {
        Found::Bound(backup) if backup.prompt == proof.prompt && backup.instructions == proof.instructions
            && backup.history == proof.history => backup.outcome(2),
        _ => Receipt::Unusable,
    }))
}

pub(super) async fn reserve_primary<C: ConversationAuthorizer>(
    tx: &mut Tx<'_>, slot: Slot<'_>, model: Model, key: &str, mut history: Value,
    prompt: &str, instructions: &str, route: Route, limit: i64,
) -> Result<Result<Submission, String>, Error> {
    let Some(submission) = plain_voice_mistral_submission(&model.base_url, &model.name, key, history.clone(), model.rates, DEADLINE)
        else { return Ok(Err("invalid Mistral Voice credential or model".into())); };
    let Some(first) = history.get_mut(0).and_then(Value::as_object_mut) else { return Ok(Err("invalid Voice history".into())); };
    if first.get("role").and_then(Value::as_str) != Some("system") || first.insert(PROOF.into(), json!(route)).is_some() {
        return Ok(Err("invalid Mistral Voice route evidence".into()));
    }
    reserve::<C>(tx, slot, model, history, prompt, instructions, submission, limit, Stage::Initial, None).await
}

pub(super) async fn reserve_secondary<C: ConversationAuthorizer>(
    tx: &mut Tx<'_>, slot: Slot<'_>, model: Model, key: &str, proof: &Rejection,
) -> Result<Result<Submission, String>, Error> {
    if slot.attempt != proof.attempt || model.id != proof.route.secondary_id || model.code != proof.route.secondary_code
        || model.name != OPENAI {
        return Ok(Err("Voice secondary does not match the first physical slot".into()));
    }
    let Some(submission) = plain_conversation_submission(&model.base_url, model.name.clone(), key, proof.history.clone(), model.rates, DEADLINE)
        else { return Ok(Err("invalid OpenAI Voice credential".into())); };
    reserve::<C>(tx, slot, model, proof.history.clone(), &proof.prompt, &proof.instructions, submission,
        2, Stage::Secondary, Some(&proof.route)).await
}

async fn reserve<C: ConversationAuthorizer>(
    tx: &mut Tx<'_>, slot: Slot<'_>, model: Model, history: Value, prompt: &str, instructions: &str,
    submission: Submission, limit: i64, stage: Stage, route: Option<&Route>,
) -> Result<Result<Submission, String>, Error> {
    let scope = ConversationScope { attempt_id:slot.attempt.into(), model_id:model.id, model_code:model.code,
        reasoning_effort:None, request_limit:Some(limit), effective_limit:limit, contact_catalog:Some(internal_contact_catalog()),
        kind:ConversationKind::Round { audio:true, driver_code:"internal".into() } };
    let (provider, source) = if stage == Stage::Initial { ("mistral", PRIMARY) } else { ("openai-api", SECONDARY) };
    let call = json!({"agent_id":slot.agent, "agent_run_id":slot.round, "conversation_round_id":slot.round,
        "llm_id":model.id,"purpose":VOICE_PURPOSE,"provider_code":provider,"provider_name":model.provider_name,
        "requested_model":model.name,"effective_model":model.name,"reasoning_effort":submission.applied_reasoning_effort(),
        "prompt":prompt,"system_prompt":instructions,"request_messages":history,"correlation_ref":format!("{source}{}",slot.attempt),
        "stream":true,"is_subscription":false,"fallback_from_llm_id":route.map(|p| p.primary_id),
        "fallback_profile_id":route.map(|p| p.secondary_profile),"fallback_reason":route.map(|_| VOICE_MISTRAL_503)});
    let outcome = reserve_standalone_conversation::<C>(tx, stage.id(slot.round), model.provider_id, scope, call).await?;
    if outcome["state"] == "admitted" { Ok(Ok(submission)) }
    else { Ok(Err(outcome["state"].as_str().unwrap_or("provider_denied").into())) }
}

pub async fn record_secondary(tx: &mut Tx<'_>, settings: &galaris_database::Settings, owner: Owner<'_>,
    completed: Completed) -> Result<(), String> {
    let db = |error| settings.diagnostic(&error);
    let proof = rejection(tx, owner).await.map_err(db)?.ok_or("the Voice first refusal no longer matches")?;
    if !matches!(physical(tx, owner, Stage::Secondary, Some(&proof)).await.map_err(db)?,
        Found::Bound(slot) if slot.status == "running" && slot.history == proof.history
            && slot.prompt == proof.prompt && slot.instructions == proof.instructions) {
        return Err("the Voice secondary no longer owns its physical slot".into());
    }
    completed.record_conversation(tx, settings, Stage::Secondary.id(owner.round)).await
}
