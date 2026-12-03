//! A single standby Responses slot for normal, tool- and media-free Chat.
//! Only a qualified DeepSeek provider already inactive in PostgreSQL may
//! select this route. Provider errors can never enter it.

use galaris_database::{Error, Row, query, query_scalar};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    DEADLINE, Model, PURPOSE, Receipt, Slot, Tx, internal_contact_catalog, read_receipt, tool,
};
use crate::{
    call_admission::reserve_standalone_conversation,
    conversation_admission::{ConversationAuthorizer, ConversationKind, ConversationScope},
    standalone_responses::{Submission, plain_conversation_submission, qualified_voice_deepseek},
};

const SOURCE: &str = "standalone-chat/deepseek-standby-v1";
const REASON: &str = "primary_provider_inactive_before_submission";

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StandbyOrigin {
    pub primary_profile: i32,
    pub primary_model: i32,
    pub fallback_profile: i32,
}

pub struct TextStandby {
    pub model: Model,
    pub origin: StandbyOrigin,
}

/// Read the exact nominated low-effort model of both profiles. The caller
/// owns the Agent profile selection and the default-profile advisory fence.
/// A locked read also prevents activation, edits and soft deletion of the
/// donor or standby provider/model/profile before the physical reservation.
pub async fn text_standby(
    tx: &mut Tx<'_>,
    primary_profile: i32,
    explicit_fallback: Option<i32>,
    lock: bool,
) -> Result<Option<TextStandby>, Error> {
    let donor = query(&format!(
        "SELECT l.id,l.llm_name,p.base_url,f.text_low_reasoning_effort
           FROM public.llm_profiles f JOIN public.llms l ON l.id=f.text_low_llm_id
           JOIN public.llm_providers p ON p.id=l.llm_provider_id
          WHERE f.id=$1 AND f.decision_llm_id IS NULL AND l.deleted_at IS NULL
            AND l.llm_name='deepseek-v4-pro' AND l.resource_type='model'
            AND l.primary_capability='chat' AND NOT l.is_subscription
            AND l.input_text AND l.output_text AND f.text_low_reasoning_effort='none'
            AND p.catalog_code='deepseek' AND p.provider_type='openai_compatible'
            AND NOT p.is_active AND p.deleted_at IS NULL AND p.user_id IS NULL
            AND p.oauth_credentials IS NULL AND p.configuration='{{}}'::jsonb {}",
        if lock {
            "FOR NO KEY UPDATE OF p FOR SHARE OF f,l"
        } else {
            ""
        },
    ))
    .bind(primary_profile)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(donor) = donor else { return Ok(None) };
    if !qualified_voice_deepseek(
        donor.try_get("base_url")?,
        donor.try_get("llm_name")?,
        donor.try_get("text_low_reasoning_effort")?,
    ) {
        return Ok(None);
    }
    let primary_model: i32 = donor.try_get("id")?;
    let fallback_profile = match explicit_fallback {
        Some(profile) => Some(profile),
        None => {
            query_scalar::<_, i32>(if lock {
                "SELECT id FROM public.llm_profiles WHERE is_default_fallback FOR SHARE"
            } else {
                "SELECT id FROM public.llm_profiles WHERE is_default_fallback"
            })
            .fetch_optional(&mut **tx)
            .await?
        }
    };
    let Some(fallback_profile) = fallback_profile.filter(|profile| *profile != primary_profile)
    else {
        return Ok(None);
    };
    let Some(model) = super::model(tx, Some(fallback_profile), lock)
        .await?
        .filter(|m| m.id != primary_model)
    else {
        return Ok(None);
    };
    Ok(Some(TextStandby {
        model,
        origin: StandbyOrigin {
            primary_profile,
            primary_model,
            fallback_profile,
        },
    }))
}

fn text_history(value: &Value) -> bool {
    value.as_array().is_some_and(|history| {
        !history.is_empty()
            && history.iter().all(|message| {
                message.as_object().is_some_and(|fields| fields.len() == 2)
                    && matches!(
                        message["role"].as_str(),
                        Some("system" | "user" | "assistant")
                    )
                    && message["content"].is_string()
            })
    })
}

/// Match the original attempt and exact frozen origin. A previously occupied
/// but mismatched slot is never treated as missing. No live profile/provider
/// lookup is needed to read a complete proof after a configuration change.
pub async fn text_standby_receipt(
    tx: &mut Tx<'_>,
    round: &str,
    agent: i32,
    requester: i32,
    model_id: i32,
    origin: &StandbyOrigin,
) -> Result<Receipt, Error> {
    let row = query(
        "SELECT c.status,c.response_text,c.upstream_request_id,c.cost,c.prompt,c.system_prompt,c.request_messages,
                jsonb_build_object('requests',1,'input_tokens',c.input_tokens,'output_tokens',c.output_tokens,
                    'cache_read_tokens',c.cache_read_tokens,'cache_write_tokens',c.cache_write_tokens,
                    'reasoning_tokens',c.reasoning_tokens,'cost',c.cost,
                    'token_quality',CASE WHEN c.usage ?& array['input_tokens','output_tokens'] THEN 'exact' ELSE 'unknown' END,
                    'cost_quality',CASE c.usage#>>'{_galaris_cost,source}' WHEN 'provider' THEN 'exact'
                       WHEN 'pricing' THEN 'estimated' ELSE 'unknown' END) AS usage,
                coalesce(c.conversation_round_id=c.id AND c.agent_run_id=c.id AND c.agent_id=$2
                    AND c.requester_user_id=$3 AND c.purpose=$4 AND c.llm_id=$5
                    AND c.fallback_from_llm_id=$8 AND c.fallback_profile_id=$9 AND c.fallback_reason=$10
                    AND c.provider_code='openai-api' AND c.reasoning_effort IS NULL
                    AND c.requested_model=c.effective_model AND (c.requested_model IN ('gpt-4o','gpt-4.1')
                         OR c.requested_model LIKE 'gpt-4o-%' OR c.requested_model LIKE 'gpt-4.1-%')
                    AND to_jsonb(c.llm_id)=a.inference_admission->'model_id'
                    AND a.inference_admission->'request_limit'='1'::jsonb
                    AND a.inference_admission->'tool_call_limit'='0'::jsonb
                    AND EXISTS (SELECT FROM public.conversation_rounds r WHERE r.id=a.round_id
                        AND r.requester_user_id=$3 AND r.driver_code='internal'
                        AND NOT r.response_only AND r.voice_session_id IS NULL)
                    AND c.deleted_at IS NULL AND c.stream AND NOT c.is_subscription AND c.tool_calls='[]'::jsonb,
                    false) AS bound
         FROM public.llm_calls c LEFT JOIN public.conversation_round_attempts a
           ON a.round_id=c.conversation_round_id AND c.correlation_ref=$6::text || ':' || a.id::text || ':' || $7::integer::text
         WHERE c.id=$1::text::uuid FOR UPDATE OF c",
    ).bind(round).bind(agent).bind(requester).bind(PURPOSE).bind(model_id).bind(SOURCE)
        .bind(origin.primary_profile).bind(origin.primary_model).bind(origin.fallback_profile).bind(REASON)
        .fetch_optional(&mut **tx).await?;
    if let Some(row) = &row
        && row.try_get::<&str, _>("status")? == "running"
        && !text_history(&row.try_get("request_messages")?)
    {
        return Ok(Receipt::Unusable);
    }
    read_receipt(row, |history| text_history(history).then_some(None))
}

/// Recheck the live decision before building the single physical request. A
/// previously resolved standby cannot be submitted after either profile or
/// its credential changes. The common Conversation admission owns the
/// reservation, requester/lease checks, budget and permit.
pub async fn reserve_text_standby<C: ConversationAuthorizer>(
    tx: &mut Tx<'_>,
    slot: Slot<'_>,
    selection: TextStandby,
    key: &str,
    history: Value,
    prompt: &str,
    instructions: &str,
) -> Result<Result<Submission, String>, Error> {
    if !text_history(&history) {
        return Ok(Err("invalid Conversation text history".into()));
    }
    let agent = query(
        "SELECT a.profile_id,a.fallback_profile_id FROM public.agents a
         WHERE a.id=$1 AND a.deleted_at IS NULL AND a.agent_driver='internal'
           AND EXISTS (SELECT FROM public.conversation_rounds r WHERE r.id=$2::text::uuid
             AND r.driver_code='internal' AND NOT r.response_only AND r.voice_session_id IS NULL)
         FOR SHARE OF a",
    )
    .bind(slot.agent)
    .bind(slot.round)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(agent) = agent else {
        return Ok(Err("standby selection changed".into()));
    };
    let primary: Option<i32> = agent.try_get("profile_id")?;
    if primary != Some(selection.origin.primary_profile) {
        return Ok(Err("standby selection changed".into()));
    }
    let current = text_standby(
        tx,
        selection.origin.primary_profile,
        agent.try_get("fallback_profile_id")?,
        true,
    )
    .await?;
    let Some(TextStandby { model, origin }) = current.filter(|current| {
        current.origin == selection.origin
            && tool::model_witness(&current.model) == tool::model_witness(&selection.model)
    }) else {
        return Ok(Err("standby selection changed".into()));
    };

    let Some(submission) = plain_conversation_submission(
        &model.base_url,
        model.name.clone(),
        key,
        history.clone(),
        model.rates,
        DEADLINE,
    ) else {
        return Ok(Err("invalid provider API credential".into()));
    };
    let scope = ConversationScope {
        attempt_id: slot.attempt.into(),
        model_id: model.id,
        model_code: model.code,
        reasoning_effort: None,
        request_limit: Some(1),
        effective_limit: 1,
        contact_catalog: Some(internal_contact_catalog()),
        kind: ConversationKind::Round {
            audio: false,
            driver_code: "internal".into(),
        },
    };
    let call = json!({
        "agent_id":slot.agent, "agent_run_id":slot.round, "conversation_round_id":slot.round,
        "llm_id":model.id, "purpose":scope.purpose(), "provider_code":"openai-api", "provider_name": model.provider_name,
        "requested_model":model.name, "effective_model":model.name, "reasoning_effort":null,
        "prompt":prompt, "system_prompt":instructions, "request_messages":history,
        "correlation_ref":format!("{SOURCE}:{}:{}",slot.attempt,origin.primary_profile), "stream":true, "is_subscription":false,
        "fallback_from_llm_id":origin.primary_model, "fallback_profile_id":origin.fallback_profile, "fallback_reason":REASON,
    });
    let outcome =
        reserve_standalone_conversation::<C>(tx, slot.round.into(), model.provider_id, scope, call)
            .await?;
    if outcome["state"] == "admitted" {
        Ok(Ok(submission))
    } else {
        Ok(Err(outcome["state"]
            .as_str()
            .unwrap_or("provider_denied")
            .into()))
    }
}
