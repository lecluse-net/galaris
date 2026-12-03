//! One plain text slot on the canonical physical Conversation ledger.

#[path = "standalone_conversation_tool.rs"]
pub mod tool;
#[path = "standalone_text_standby.rs"]
mod text_standby;
#[path = "standalone_voice_profile.rs"]
pub mod voice_profile;
#[path = "standalone_voice_failover.rs"]
pub mod voice_failover;

pub use text_standby::{StandbyOrigin, TextStandby, reserve_text_standby, text_standby, text_standby_receipt};

use std::time::Duration;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use galaris_database::{Error, PgRow, Postgres, Row, Settings, Transaction, query, query_scalar};
use serde_json::{Value, json};

use crate::{
    call_admission::reserve_standalone_conversation,
    conversation_admission::{ConversationAuthorizer, ConversationKind, ConversationScope},
    standalone_responses::{
        Completed, Submission, normal_openrouter_submission, openrouter, plain_conversation_submission,
        plain_text_deepseek_submission,
        plain_voice_anthropic_chat_submission, plain_voice_deepseek_submission,
        plain_voice_gemini_submission, plain_voice_huggingface_submission,
        plain_voice_perplexity_submission, qualified_plain_openai,
        qualified_normal_openrouter, qualified_voice_anthropic_chat, qualified_voice_deepseek, qualified_voice_gemini,
        voice_openai_reasoning_submission,
    },
};

type Tx<'a> = Transaction<'a, Postgres>;
const PURPOSE: &str = "conversation.text";
const SOURCE: &str = "standalone-chat/v1";
const ANTHROPIC_SOURCE: &str = "standalone-chat/anthropic-v1";
const DEEPSEEK_SOURCE: &str = "standalone-chat/deepseek-v1";
const GEMINI_SOURCE: &str = "standalone-chat/gemini-v1";
const OPENROUTER_SOURCE: &str = "standalone-chat/openrouter-v1";
const VOICE_PURPOSE: &str = "conversation.audio";
const VOICE_SOURCE: &str = "standalone-voice/v1";
pub const DEADLINE: Duration = Duration::from_secs(30);

/// Direct text routes with a separate durable receipt, never inferred from
/// a physical provider row. Only the closed text policies select them.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ClosedChat {
    Anthropic,
    DeepSeek,
    Gemini,
    OpenRouter,
}

impl ClosedChat {
    fn source(self) -> &'static str {
        match self {
            Self::Anthropic => ANTHROPIC_SOURCE,
            Self::DeepSeek => DEEPSEEK_SOURCE,
            Self::Gemini => GEMINI_SOURCE,
            Self::OpenRouter => OPENROUTER_SOURCE,
        }
    }

    fn provider(self) -> (&'static str, &'static str) {
        match self {
            Self::Anthropic => ("anthropic-api", "claude-sonnet-4-6"),
            Self::DeepSeek => ("deepseek", "deepseek-v4-pro"),
            Self::Gemini => ("gemini", "gemini-3.5-flash-lite"),
            Self::OpenRouter => (openrouter::CATALOG, openrouter::MODEL),
        }
    }

    fn effort(self) -> &'static str {
        match self {
            Self::Anthropic | Self::DeepSeek => "none",
            Self::Gemini => "low",
            Self::OpenRouter => openrouter::EFFORT,
        }
    }
}

pub struct Model {
    pub id: i32,
    pub code: String,
    pub encrypted_key: String,
    pub input_image: bool,
    closed_chat: Option<ClosedChat>,
    name: String,
    provider_id: i32,
    provider_name: String,
    base_url: String,
    rates: [Option<f64>; 3],
}

impl Model {
    pub fn closed_chat(&self) -> Option<ClosedChat> { self.closed_chat }
}

/// Never swap the nominated low text model for standard or another profile.
pub async fn model(tx: &mut Tx<'_>, explicit: Option<i32>, lock: bool) -> Result<Option<Model>, Error> {
    select_model(tx, explicit, lock, false).await
}

/// Available only to the closed text admission policies. Other callers
/// keep the original OpenAI-only `model` port.
pub async fn normal_text_model(tx: &mut Tx<'_>, profile: i32, lock: bool) -> Result<Option<Model>, Error> {
    select_model(tx, Some(profile), lock, true).await
}

/// A reader that already locked its concrete profile may fence the inherited
/// selection until the round, provider call, or delivery commits.
pub async fn current_chat_profile(tx: &mut Tx<'_>, lock: bool) -> Result<Option<i32>, Error> {
    Ok(query_scalar::<_, String>(if lock {
        "SELECT btrim(value) FROM public.params WHERE name=$1 AND value IS NOT NULL FOR SHARE"
    } else {
        "SELECT btrim(value) FROM public.params WHERE name=$1 AND value IS NOT NULL"
    })
        .bind(crate::dbadmin::CURRENT_PARAM).fetch_optional(&mut **tx).await?
        .and_then(|value| value.parse::<i32>().ok()))
}

async fn select_model(tx: &mut Tx<'_>, explicit: Option<i32>, lock: bool, allow_closed_chat: bool) -> Result<Option<Model>, Error> {
    let profile = if let Some(id) = explicit { Some(id) } else {
        current_chat_profile(tx, lock).await?
    };
    let Some(profile) = profile else { return Ok(None) };
    // The installed OpenRouter reference model declares both Vision and Chat.
    // Accept its explicit Chat capability without broadening the other profiles.
    let sql = format!(
        "SELECT l.id, l.code, l.llm_name, l.cost_per_input_token, l.cost_per_cached_input_token,
                l.cost_per_output_token, p.id AS provider, p.name, p.base_url, p.api_key,p.catalog_code,
                f.text_low_reasoning_effort, l.input_image
          FROM public.llm_profiles f JOIN public.llms l ON l.id=f.text_low_llm_id
          JOIN public.llm_providers p ON p.id=l.llm_provider_id
          WHERE f.id=$1 AND l.deleted_at IS NULL
            AND l.resource_type='model' AND NOT l.is_subscription
            AND (l.primary_capability='chat' OR (
                $2 AND p.catalog_code=$3 AND l.llm_name=$4 AND f.text_low_reasoning_effort=$5
                AND l.service_capabilities @> '[\"chat\"]'::jsonb))
            AND l.input_text AND l.output_text
            AND (p.catalog_code='openai-api' OR ($2 AND p.catalog_code IN ('anthropic-api','deepseek','gemini','openrouter')))
            AND p.provider_type='openai_compatible'
            AND p.is_active AND p.deleted_at IS NULL AND p.user_id IS NULL
            AND p.oauth_credentials IS NULL AND p.configuration='{{}}'::jsonb AND p.api_key IS NOT NULL {}",
        if lock { "FOR NO KEY UPDATE OF p FOR SHARE OF f,l" } else { "" },
    );
    let row = query(&sql).bind(profile).bind(allow_closed_chat)
        .bind(openrouter::CATALOG).bind(openrouter::MODEL).bind(openrouter::EFFORT)
        .fetch_optional(&mut **tx).await?;
    let Some(row) = row else { return Ok(None) };
    let name: String = row.try_get("llm_name")?;
    let base_url: String = row.try_get("base_url")?;
    let effort = row.try_get("text_low_reasoning_effort")?;
    let closed_chat = match row.try_get::<&str,_>("catalog_code")? {
        "anthropic-api" if effort == Some("none") && qualified_voice_anthropic_chat(&base_url, &name, effort) => {
            Some(ClosedChat::Anthropic)
        }
        "deepseek" if qualified_voice_deepseek(&base_url, &name, effort) => Some(ClosedChat::DeepSeek),
        "gemini" if qualified_voice_gemini(&base_url, &name, effort) => Some(ClosedChat::Gemini),
        openrouter::CATALOG if qualified_normal_openrouter(&base_url, &name, effort) => Some(ClosedChat::OpenRouter),
        "openai-api" if qualified_plain_openai(&base_url, &name, effort) => None,
        _ => return Ok(None),
    };
    Ok(Some(Model {
        id: row.try_get("id")?, code: row.try_get("code")?, encrypted_key: row.try_get("api_key")?,
        input_image: closed_chat.is_none() && row.try_get::<bool,_>("input_image")?, closed_chat,
        name, provider_id: row.try_get("provider")?, provider_name: row.try_get("name")?, base_url,
        rates: [row.try_get("cost_per_input_token")?, row.try_get("cost_per_cached_input_token")?,
                row.try_get("cost_per_output_token")?],
    }))
}

pub enum Receipt {
    Absent,
    Running,
    Complete { text: String, prompt: String, instructions: String, cost: f64, usage: Value, image: Option<ImageManifest> },
    Unusable,
}

/// No receipt is ever inferred from memory or merely from the transport's result.
/// The round UUID is the stable slot. Its original attempt remains the witness.
pub async fn receipt(tx: &mut Tx<'_>, round: &str, agent: i32, requester: i32) -> Result<Receipt, Error> {
    scoped_receipt(tx, round, agent, requester, None, None).await
}

pub async fn closed_text_receipt(
    tx: &mut Tx<'_>, round: &str, agent: i32, requester: i32, route: ClosedChat, model_id: i32,
) -> Result<Receipt, Error> {
    scoped_receipt(tx, round, agent, requester, None, Some((route, model_id))).await
}

/// Validate the exact VoiceSession as well as the round, requester and
/// original attempt. A text receipt or previous call is never a Voice reply.
pub async fn voice_receipt(
    tx: &mut Tx<'_>, round: &str, session: &str, agent: i32, requester: i32,
) -> Result<Receipt, Error> {
    let standard = scoped_receipt(tx, round, agent, requester, Some(session), None).await?;
    if matches!(standard, Receipt::Unusable)
        && let Some(bound) = voice_failover::receipt(tx, voice_failover::Owner { round, session, agent, requester }).await?
    {
        return Ok(bound);
    }
    Ok(standard)
}

async fn scoped_receipt(
    tx: &mut Tx<'_>, round: &str, agent: i32, requester: i32, session: Option<&str>, closed: Option<(ClosedChat, i32)>,
) -> Result<Receipt, Error> {
    let (purpose, source) = if session.is_some() {
        (VOICE_PURPOSE, VOICE_SOURCE)
    } else if let Some((route, _)) = closed {
        (PURPOSE, route.source())
    } else {
        (PURPOSE, SOURCE)
    };
    let row = query(
        "SELECT c.status, c.response_text, c.upstream_request_id, c.cost, c.prompt, c.system_prompt,
                c.request_messages,
                jsonb_build_object('requests',1,'input_tokens',c.input_tokens,'output_tokens',c.output_tokens,
                    'cache_read_tokens',c.cache_read_tokens,'cache_write_tokens',c.cache_write_tokens,
                    'reasoning_tokens',c.reasoning_tokens,'cost',c.cost,
                    'token_quality',CASE WHEN c.usage ?& array['input_tokens','output_tokens'] THEN 'exact' ELSE 'unknown' END,
                    'cost_quality',CASE c.usage#>>'{_galaris_cost,source}' WHEN 'provider' THEN 'exact'
                       WHEN 'pricing' THEN 'estimated' ELSE 'unknown' END) AS usage,
                coalesce(c.conversation_round_id=c.id AND c.agent_run_id=c.id AND c.agent_id=$2
                    AND c.requester_user_id=$3 AND c.purpose=$4
                    AND (($7::int IS NULL AND ((c.provider_code='openai-api' AND c.reasoning_effort IS NULL
                          AND c.requested_model<>'gpt-5.4') OR ($6::text IS NOT NULL
                        AND ((c.provider_code='deepseek' AND c.requested_model='deepseek-v4-pro')
                          OR (c.provider_code='gemini' AND c.requested_model='gemini-3.5-flash-lite'
                            AND c.effective_model=c.requested_model AND c.reasoning_effort='low')
                          OR (c.provider_code='openai-api' AND c.requested_model='gpt-5.4'
                            AND c.effective_model=c.requested_model AND c.reasoning_effort='low')
                          OR (c.provider_code='anthropic-api' AND c.requested_model='claude-sonnet-4-6'
                            AND c.effective_model=c.requested_model AND c.reasoning_effort='none')
                          OR (c.provider_code='huggingface' AND c.requested_model='openai/gpt-oss-120b'
                            AND c.effective_model=c.requested_model AND c.reasoning_effort='none')
                          OR (c.provider_code='perplexity' AND c.requested_model='openai/gpt-5.6-luna'
                            AND c.effective_model=c.requested_model AND c.reasoning_effort='none'))
                        AND c.fallback_from_llm_id IS NULL AND c.fallback_profile_id IS NULL AND c.fallback_reason IS NULL)))
                        OR ($7::int IS NOT NULL AND c.llm_id=$7 AND c.provider_code=$8
                            AND c.requested_model=$9 AND c.effective_model=c.requested_model
                            AND c.reasoning_effort=$10 AND c.fallback_from_llm_id IS NULL
                            AND c.fallback_profile_id IS NULL AND c.fallback_reason IS NULL))
                    AND to_jsonb(c.llm_id)=a.inference_admission->'model_id'
                    AND a.inference_admission->'request_limit'='1'::jsonb
                    AND a.inference_admission->'tool_call_limit'='0'::jsonb
                    AND ($6::text IS NULL OR EXISTS (SELECT FROM public.conversation_rounds r
                              JOIN public.voice_sessions s ON s.id=r.voice_session_id
                            WHERE r.id=a.round_id AND s.id=$6::text::uuid AND s.messenger_room_id=r.room_id
                              AND r.requester_user_id=$3 AND s.requester_user_id=$3))
                    AND c.deleted_at IS NULL AND NOT c.is_subscription AND c.tool_calls='[]'::jsonb, false) AS bound
         FROM public.llm_calls c LEFT JOIN public.conversation_round_attempts a
           ON a.round_id=c.conversation_round_id AND c.correlation_ref=$5 || ':' || a.id::text
         WHERE c.id=$1::text::uuid FOR UPDATE OF c",
    ).bind(round).bind(agent).bind(requester).bind(purpose).bind(source).bind(session)
        .bind(closed.map(|(_, id)| id)).bind(closed.map(|(route, _)| route.provider().0))
        .bind(closed.map(|(route, _)| route.provider().1)).bind(closed.map(|(route, _)| route.effort()))
        .fetch_optional(&mut **tx).await?;
    read_receipt(row, read_image_manifest)
}

fn read_receipt(
    row: Option<PgRow>,
    read_history: impl FnOnce(&Value) -> Option<Option<ImageManifest>>,
) -> Result<Receipt, Error> {
    let Some(row) = row else { return Ok(Receipt::Absent) };
    if !row.try_get::<bool, _>("bound")? { return Ok(Receipt::Unusable); }
    match row.try_get::<&str, _>("status")? {
        "running" => Ok(Receipt::Running),
        "completed" if row.try_get::<Option<&str>, _>("upstream_request_id")?.is_some_and(|id| !id.is_empty()) => {
            let text: String = row.try_get("response_text")?;
            if text.trim().is_empty() { return Ok(Receipt::Unusable); }
            let history: Value = row.try_get("request_messages")?;
            let Some(image) = read_history(&history) else { return Ok(Receipt::Unusable); };
            Ok(Receipt::Complete { text, prompt: row.try_get("prompt")?, instructions: row.try_get("system_prompt")?,
                cost: row.try_get("cost")?, usage: row.try_get("usage")?, image })
        }
        _ => Ok(Receipt::Unusable),
    }
}

pub struct Slot<'a> {
    pub round: &'a str,
    pub attempt: &'a str,
    pub agent: i32,
}

#[derive(Debug, Eq, PartialEq)]
pub struct ImageManifest {
    pub history_index: usize,
    pub uri: String,
    pub sha256: String,
}

pub struct PreparedImage {
    pub manifest: ImageManifest,
    pub bytes: Vec<u8>,
}

fn read_image_manifest(history: &Value) -> Option<Option<ImageManifest>> {
    let mut image = None;
    for (index, message) in history.as_array()?.iter().enumerate() {
        if let Some(resource) = message.get("resource_image") {
            if image.is_some() || message["role"] != "user" {
                return None;
            }
            let uri = resource["uri"].as_str()?.to_owned();
            let sha256 = resource["sha256"].as_str()?.to_owned();
            image = Some(ImageManifest { history_index: index, uri, sha256 });
        }
    }
    Some(image)
}

/// Keep the stable URI and integrity witness on the physical receipt, never
/// the image content. Only the ephemeral transport holds the data URL.
fn frame_image(capture: &mut Value, wire: &mut Value, image: &PreparedImage) -> Option<()> {
    let ImageManifest { history_index, uri, sha256 } = &image.manifest;
    let record = capture.get_mut(*history_index)?.as_object_mut()?;
    if record.get("role")?.as_str()? != "user" { return None; }
    let text = record.get("content")?.as_str()?.to_owned();
    record.insert("resource_image".into(), json!({"uri":uri,"sha256":sha256}));
    *wire.get_mut(*history_index)? = json!({"role":"user","content":[
        {"type":"input_text","text":text},
        {"type":"input_image","image_url":format!("data:image/png;base64,{}", STANDARD.encode(&image.bytes))}
    ]});
    Some(())
}

pub fn internal_contact_catalog() -> Value {
    json!({"bridges":{"internal":{"identity_param":null,"external_contacts":false}},"delegated_platforms":[]})
}

pub async fn reserve<C: ConversationAuthorizer>(
    tx: &mut Tx<'_>, slot: Slot<'_>, model: Model, key: &str, history: Value, prompt: &str, instructions: &str,
    image: Option<&PreparedImage>,
) -> Result<Result<Submission, String>, Error> {
    reserve_for::<C>(tx, slot, model, key, history, prompt, instructions, image, None).await
}

/// Voice has an independently authorized, audio Conversation round. Never
/// create a text round or qualify tools by pretending this is a Chat request.
pub async fn reserve_voice<C: ConversationAuthorizer>(
    tx: &mut Tx<'_>, slot: Slot<'_>, selection: voice_profile::Selected, history: Value, prompt: &str, instructions: &str,
    limit: i64,
) -> Result<Result<Submission, String>, Error> {
    let voice_profile::Selected { model, credential, fallback, transport, pending } = selection;
    if let Some(pending) = pending {
        return voice_failover::reserve_primary::<C>(tx, slot, model, &credential, history,
            prompt, instructions, pending.route, limit).await;
    }
    reserve_for::<C>(tx, slot, model, &credential, history, prompt, instructions, None, Some((transport, fallback))).await
}

pub async fn reserve_voice_secondary<C: ConversationAuthorizer>(
    tx: &mut Tx<'_>, slot: Slot<'_>, selection: voice_profile::Selected, proof: &voice_failover::Rejection,
) -> Result<Result<Submission, String>, Error> {
    let Some(voice_profile::Pending { model, credential, route }) = selection.pending else {
        return Ok(Err("the Voice fallback profile changed".into()));
    };
    if route != proof.route {
        return Ok(Err("the Voice fallback profile changed".into()));
    }
    voice_failover::reserve_secondary::<C>(tx, slot, model, &credential, proof).await
}

async fn reserve_for<C: ConversationAuthorizer>(
    tx: &mut Tx<'_>, slot: Slot<'_>, model: Model, key: &str, mut history: Value, prompt: &str, instructions: &str,
    image: Option<&PreparedImage>, voice: Option<(voice_profile::Transport, Option<voice_profile::Fallback>)>,
) -> Result<Result<Submission, String>, Error> {
    let mut input = history.clone();
    if let Some(image) = image
        && (!model.input_image || frame_image(&mut history, &mut input, image).is_none())
    {
        return Ok(Err("invalid Conversation image input".into()));
    }
    let audio = voice.is_some();
    let (transport, fallback) = voice.unwrap_or_else(|| (match model.closed_chat {
        Some(ClosedChat::Anthropic) => voice_profile::Transport::AnthropicChat,
        Some(ClosedChat::DeepSeek) => voice_profile::Transport::DeepSeek,
        Some(ClosedChat::Gemini) => voice_profile::Transport::Gemini,
        None | Some(ClosedChat::OpenRouter) => voice_profile::Transport::OpenAi,
    }, None));
    let (provider_code, submission) = match transport {
        voice_profile::Transport::OpenAi if model.closed_chat == Some(ClosedChat::OpenRouter) => {
            if audio || image.is_some() {
                return Ok(Err("OpenRouter Responses requires an ordinary text-only Chat".into()));
            }
            (openrouter::CATALOG, normal_openrouter_submission(
                &model.base_url, &model.name, key, &input, instructions, model.rates, DEADLINE,
            ))
        }
        voice_profile::Transport::OpenAi => ("openai-api", plain_conversation_submission(
            &model.base_url, model.name.clone(), key, input, model.rates, DEADLINE,
        )),
        voice_profile::Transport::OpenAiReasoning => ("openai-api", voice_openai_reasoning_submission(
            &model.base_url, model.name.clone(), key, input, model.rates, DEADLINE,
        )),
        voice_profile::Transport::DeepSeek if !audio => ("deepseek", plain_text_deepseek_submission(
            &model.base_url, model.name.clone(), key, input, model.rates, DEADLINE,
        )),
        voice_profile::Transport::DeepSeek => ("deepseek", plain_voice_deepseek_submission(
            &model.base_url, model.name.clone(), key, input, model.rates, DEADLINE,
        )),
        voice_profile::Transport::Gemini => ("gemini", plain_voice_gemini_submission(
            &model.base_url, model.name.clone(), key, input, model.rates, DEADLINE,
        )),
        voice_profile::Transport::AnthropicChat => ("anthropic-api", plain_voice_anthropic_chat_submission(
            &model.base_url, model.name.clone(), key, input, model.rates, DEADLINE,
        )),
        voice_profile::Transport::HuggingFace => ("huggingface", plain_voice_huggingface_submission(
            &model.base_url, model.name.clone(), key, input, model.rates, DEADLINE,
        )),
        voice_profile::Transport::Perplexity => ("perplexity", plain_voice_perplexity_submission(
            &model.base_url, model.name.clone(), key, input, model.rates, DEADLINE,
        )),
        voice_profile::Transport::Mistral => return Ok(Err("Mistral Voice requires a bound fallback route".into())),
    };
    let Some(submission) = submission else { return Ok(Err("invalid provider API credential".into())); };
    let scope = ConversationScope {
        attempt_id: slot.attempt.into(), model_id: model.id, model_code: model.code,
        reasoning_effort: None, request_limit: Some(1), effective_limit: 1,
        contact_catalog: Some(internal_contact_catalog()),
        kind: ConversationKind::Round { audio, driver_code: "internal".into() },
    };
    let purpose = scope.purpose();
    let source = if audio { VOICE_SOURCE } else { model.closed_chat.map_or(SOURCE, ClosedChat::source) };
    let mut call = json!({
        "agent_id":slot.agent, "agent_run_id":slot.round, "conversation_round_id":slot.round,
        "llm_id":model.id, "purpose":purpose, "provider_code":provider_code, "provider_name": model.provider_name,
        "requested_model":model.name, "effective_model":model.name,
        "reasoning_effort":submission.applied_reasoning_effort(),
        "prompt":prompt, "system_prompt":instructions, "request_messages":history,
        "correlation_ref":format!("{source}:{}",slot.attempt), "stream":true, "is_subscription":false,
    });
    if let Some(proof) = fallback {
        call["fallback_from_llm_id"] = json!(proof.from);
        call["fallback_profile_id"] = json!(proof.profile);
        call["fallback_reason"] = json!(proof.reason());
    }
    let outcome = reserve_standalone_conversation::<C>(
        tx, slot.round.into(), model.provider_id, scope, call,
    ).await?;
    if outcome["state"] == "admitted" { Ok(Ok(submission)) }
    else { Ok(Err(outcome["state"].as_str().unwrap_or("provider_denied").into())) }
}

pub async fn record(tx: &mut Tx<'_>, settings: &Settings, round: &str, completed: Completed) -> Result<(), String> {
    completed.record_conversation(tx, settings, round.into()).await
}

/// A lost worker never resumes a call after the request may have left the host.
/// Check the exact native slot again before settling it and releasing its permit.
pub async fn reconcile_abandoned(
    tx: &mut Tx<'_>, settings: &Settings, round: &str, agent: i32, requester: i32,
) -> Result<(), String> {
    if matches!(receipt(tx, round, agent, requester).await.map_err(|error| settings.diagnostic(&error))?, Receipt::Running) {
        record(tx, settings, round, Completed::ambiguous()).await?;
    }
    Ok(())
}
