//! One plain Responses slot on the canonical physical Conversation ledger.

#[path = "standalone_conversation_tool.rs"]
pub mod tool;
#[path = "standalone_voice_profile.rs"]
pub mod voice_profile;

use std::time::Duration;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use galaris_database::{Error, Postgres, Row, Settings, Transaction, query, query_scalar};
use serde_json::{Value, json};

use crate::{
    call_admission::reserve_standalone_conversation,
    conversation_admission::{ConversationAuthorizer, ConversationKind, ConversationScope},
    standalone_responses::{
        Completed, Submission, plain_conversation_submission, plain_voice_deepseek_submission, qualified_plain_openai,
    },
};

type Tx<'a> = Transaction<'a, Postgres>;
const PURPOSE: &str = "conversation.text";
const SOURCE: &str = "standalone-chat/v1";
const VOICE_PURPOSE: &str = "conversation.audio";
const VOICE_SOURCE: &str = "standalone-voice/v1";
pub const DEADLINE: Duration = Duration::from_secs(30);

pub struct Model {
    pub id: i32,
    pub code: String,
    pub encrypted_key: String,
    pub input_image: bool,
    name: String,
    provider_id: i32,
    provider_name: String,
    base_url: String,
    rates: [Option<f64>; 3],
}

/// Never swap the nominated low text model for standard or another profile.
pub async fn model(tx: &mut Tx<'_>, explicit: Option<i32>, lock: bool) -> Result<Option<Model>, Error> {
    let profile = if let Some(id) = explicit { Some(id) } else {
        query_scalar::<_, String>(if lock {
            "SELECT btrim(value) FROM public.params WHERE name=$1 AND value IS NOT NULL FOR SHARE"
        } else {
            "SELECT btrim(value) FROM public.params WHERE name=$1 AND value IS NOT NULL"
        })
            .bind(crate::dbadmin::CURRENT_PARAM).fetch_optional(&mut **tx).await?
            .and_then(|value| value.parse::<i32>().ok())
    };
    let Some(profile) = profile else { return Ok(None) };
    let sql = format!(
        "SELECT l.id, l.code, l.llm_name, l.cost_per_input_token, l.cost_per_cached_input_token,
                l.cost_per_output_token, p.id AS provider, p.name, p.base_url, p.api_key,
                f.text_low_reasoning_effort, l.input_image
          FROM public.llm_profiles f JOIN public.llms l ON l.id=f.text_low_llm_id
          JOIN public.llm_providers p ON p.id=l.llm_provider_id
          WHERE f.id=$1 AND l.deleted_at IS NULL
            AND l.resource_type='model' AND l.primary_capability='chat' AND NOT l.is_subscription
            AND l.input_text AND l.output_text
            AND p.catalog_code='openai-api' AND p.provider_type='openai_compatible'
            AND p.is_active AND p.deleted_at IS NULL AND p.user_id IS NULL
            AND p.oauth_credentials IS NULL AND p.configuration='{{}}'::jsonb AND p.api_key IS NOT NULL {}",
        if lock { "FOR NO KEY UPDATE OF p FOR SHARE OF f,l" } else { "" },
    );
    let row = query(&sql).bind(profile).fetch_optional(&mut **tx).await?;
    let Some(row) = row else { return Ok(None) };
    let name: String = row.try_get("llm_name")?;
    let base_url: String = row.try_get("base_url")?;
    if !qualified_plain_openai(&base_url, &name, row.try_get("text_low_reasoning_effort")?) {
        return Ok(None);
    }
    Ok(Some(Model {
        id: row.try_get("id")?, code: row.try_get("code")?, encrypted_key: row.try_get("api_key")?,
        input_image: row.try_get("input_image")?,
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
    scoped_receipt(tx, round, agent, requester, None).await
}

/// Validate the exact VoiceSession as well as the round, requester and
/// original attempt. A text receipt or previous call is never a Voice reply.
pub async fn voice_receipt(
    tx: &mut Tx<'_>, round: &str, session: &str, agent: i32, requester: i32,
) -> Result<Receipt, Error> {
    scoped_receipt(tx, round, agent, requester, Some(session)).await
}

async fn scoped_receipt(
    tx: &mut Tx<'_>, round: &str, agent: i32, requester: i32, session: Option<&str>,
) -> Result<Receipt, Error> {
    let (purpose, source) = if session.is_some() {
        (VOICE_PURPOSE, VOICE_SOURCE)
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
                    AND (c.provider_code='openai-api' OR ($6::text IS NOT NULL AND c.provider_code='deepseek'
                        AND c.requested_model='deepseek-v4-pro' AND c.fallback_from_llm_id IS NULL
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
        .fetch_optional(&mut **tx).await?;
    let Some(row) = row else { return Ok(Receipt::Absent) };
    if !row.try_get::<bool, _>("bound")? { return Ok(Receipt::Unusable); }
    match row.try_get::<&str, _>("status")? {
        "running" => Ok(Receipt::Running),
        "completed" if row.try_get::<Option<&str>, _>("upstream_request_id")?.is_some_and(|id| !id.is_empty()) => {
            let text: String = row.try_get("response_text")?;
            if text.trim().is_empty() { return Ok(Receipt::Unusable); }
            let history: Value = row.try_get("request_messages")?;
            let Some(image) = read_image_manifest(&history) else { return Ok(Receipt::Unusable); };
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
) -> Result<Result<Submission, String>, Error> {
    let voice_profile::Selected { model, credential, fallback, transport } = selection;
    reserve_for::<C>(tx, slot, model, &credential, history, prompt, instructions, None, Some((transport, fallback))).await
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
    let (transport, fallback) = voice.unwrap_or((voice_profile::Transport::OpenAi, None));
    let (provider_code, submission) = match transport {
        voice_profile::Transport::OpenAi => ("openai-api", plain_conversation_submission(
            &model.base_url, model.name.clone(), key, input, model.rates, DEADLINE,
        )),
        voice_profile::Transport::DeepSeek => ("deepseek", plain_voice_deepseek_submission(
            &model.base_url, model.name.clone(), key, input, model.rates, DEADLINE,
        )),
    };
    let Some(submission) = submission else { return Ok(Err("invalid provider API credential".into())); };
    let scope = ConversationScope {
        attempt_id: slot.attempt.into(), model_id: model.id, model_code: model.code,
        reasoning_effort: None, request_limit: Some(1), effective_limit: 1,
        contact_catalog: Some(internal_contact_catalog()),
        kind: ConversationKind::Round { audio, driver_code: "internal".into() },
    };
    let purpose = scope.purpose();
    let source = if audio { VOICE_SOURCE } else { SOURCE };
    let mut call = json!({
        "agent_id":slot.agent, "agent_run_id":slot.round, "conversation_round_id":slot.round,
        "llm_id":model.id, "purpose":purpose, "provider_code":provider_code, "provider_name": model.provider_name,
        "requested_model":model.name, "effective_model":model.name,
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
