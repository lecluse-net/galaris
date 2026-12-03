//! Sealed tool-free policy for an explicit reply. Never reuse a normal round's tool binding.

use galaris_authorize::role_privileges::lock_effective_privilege;
use galaris_database::{Error, Row, query, query_scalar};
use galaris_messenger::standalone_room_write::lock_owner_dialogue;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{Context, Tx, wire};

pub(super) const MARKER: &str = "standalone_conversation_reply";
const VERSION: &str = "reply/closed-chat-v1";

#[derive(Clone, Copy, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Codec { Anthropic, DeepSeek, Gemini }

#[derive(Clone, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Binding {
    version: String,
    round: String,
    anchor: String,
    pub role_id: Option<i32>,
    pub model_id: i32,
    codec: Codec,
    witness: [u8; 32],
}

impl Binding {
    pub fn route(&self) -> wire::ClosedChat {
        match self.codec {
            Codec::Anthropic => wire::ClosedChat::Anthropic,
            Codec::DeepSeek => wire::ClosedChat::DeepSeek,
            Codec::Gemini => wire::ClosedChat::Gemini,
        }
    }

    pub fn matches(&self, model: &wire::Model) -> bool {
        model.id == self.model_id && model.closed_chat() == Some(self.route())
            && self.witness == wire::tool::model_witness(model)
    }
}

pub(super) enum Proof { Qualified(Binding), Busy, Unsupported }

pub(super) async fn prove(tx: &mut Tx<'_>, round: &str, context: &Context, role_id: Option<i32>) -> Result<Proof, Error> {
    let Some(profile) = context.profile else { return Ok(Proof::Unsupported); };
    if context.image.is_some() { return Ok(Proof::Unsupported); }
    let Some(model) = wire::normal_text_model(tx, profile, false).await? else { return Ok(Proof::Unsupported); };
    let codec = match model.closed_chat() {
        Some(wire::ClosedChat::Anthropic) => Codec::Anthropic,
        Some(wire::ClosedChat::DeepSeek) => Codec::DeepSeek,
        Some(wire::ClosedChat::Gemini) => Codec::Gemini,
        None | Some(wire::ClosedChat::OpenRouter) => return Ok(Proof::Unsupported),
    };
    let user = context.target.requester;
    if !lock_effective_privilege(tx, user, role_id, "CHAT_SEND").await? {
        return Ok(Proof::Unsupported);
    }
    let role_all = lock_effective_privilege(tx, user, role_id, "AGENT_MANAGE_ALL").await?;
    if !lock_owner_dialogue(tx, &context.target, role_all).await? {
        return Ok(Proof::Unsupported);
    }
    // A profile writer may already hold the singleton and wait for an Agent
    // row locked by the Chat context. Do not wait while holding our row locks.
    if !query_scalar::<_, bool>("SELECT pg_try_advisory_xact_lock_shared(hashtext('app.llm.default-fallback-profile'))")
        .fetch_one(&mut **tx).await?
    {
        return Ok(Proof::Busy);
    }
    let direct = query_scalar::<_, i32>(
        "SELECT p.id FROM public.agents a JOIN public.llm_profiles p ON p.id=a.profile_id
         WHERE a.id=$1 AND p.id=$2 AND p.text_low_llm_id=$3 AND a.fallback_profile_id IS NULL
           AND NOT EXISTS(SELECT 1 FROM public.llm_profiles f WHERE f.is_default_fallback
                    AND f.id<>p.id AND f.text_low_llm_id IS NOT NULL AND f.text_low_llm_id<>$3)
         FOR SHARE OF a,p",
    ).bind(context.target.agent).bind(profile).bind(model.id).fetch_optional(&mut **tx).await?;
    if direct.is_none() { return Ok(Proof::Unsupported); }
    Ok(Proof::Qualified(Binding { version:VERSION.into(), round:round.into(), anchor:context.anchor_id.clone(),
        role_id, model_id:model.id, codec, witness:wire::tool::model_witness(&model) }))
}

/// Outer None denotes invalid metadata. Inner None is an older unsealed
/// explicit reply and never adopts one of the new closed Chat providers.
pub(super) async fn read(tx: &mut Tx<'_>, round: &str) -> Result<Option<Option<Binding>>, Error> {
    let rows = query(
        "SELECT m.id::text, m.metadata ? $2 AS marked, m.metadata->$2::text AS bound
         FROM public.conversation_round_messages l JOIN public.messenger_messages m ON m.id=l.message_id
         WHERE l.round_id=$1::text::uuid AND l.role='input' ORDER BY l.sequence LIMIT 25 FOR SHARE OF l,m",
    ).bind(round).bind(MARKER).fetch_all(&mut **tx).await?;
    if rows.len() > 24 { return Ok(None); }
    let mut binding = None;
    for (index, row) in rows.iter().enumerate() {
        if !row.try_get::<bool, _>("marked")? { continue; }
        if index + 1 != rows.len() { return Ok(None); }
        let value: Option<Value> = row.try_get("bound")?;
        let Some(value) = value.and_then(|value| serde_json::from_value::<Binding>(value).ok()) else { return Ok(None); };
        if value.version != VERSION || value.round != round || value.anchor != row.try_get::<&str, _>("id")?
            || value.role_id.is_some_and(|id| id <= 0) || value.model_id <= 0
        {
            return Ok(None);
        }
        binding = Some(value);
    }
    Ok(Some(binding))
}

pub(super) async fn persist(tx: &mut Tx<'_>, bound: &Binding) -> Result<bool, Error> {
    let result = query_scalar::<_, bool>(
        "UPDATE public.messenger_messages m SET metadata=m.metadata || $3
         FROM public.conversation_rounds r JOIN public.conversation_round_messages l ON l.round_id=r.id
         WHERE r.id=$1::text::uuid AND m.id=$2::text::uuid AND l.message_id=m.id AND l.role='input'
           AND r.status IN ('FROZEN','PAUSED') AND NOT r.response_only
           AND m.platform='internal' AND m.direction='inbound' AND m.status='admitted' AND NOT m.metadata ? $4
         RETURNING true",
    ).bind(&bound.round).bind(&bound.anchor).bind(json!({(MARKER):bound})).bind(MARKER)
        .fetch_optional(&mut **tx).await?;
    Ok(result == Some(true))
}
