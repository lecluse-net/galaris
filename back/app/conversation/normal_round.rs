//! Proof of the existing normal human dialogue policy for one closed catalogue.

use galaris_database::{Error, Row, query, query_scalar};
use galaris_messenger::standalone_room_write::{Target, has_pending_interaction};
use galaris_services::conversation_catalog::{Profile, ReadTool, prove_text_profile};
use galaris_services::mcp_read::ReadTransport;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{Context, Tx, wire};

pub(super) const MARKER: &str = "standalone_conversation_text";
const VERSION: &str = "local-text/v1";
const SSE_VERSION: &str = "local-text/sse-read-v1";

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(super) struct MediaBinding {
    pub role_id: i32,
    pub uri: String,
    pub sha256: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(super) struct Binding {
    version: String,
    pub model_id: i32,
    pub model_code: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media: Option<MediaBinding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read: Option<ReadBinding>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(super) struct ReadBinding {
    pub role_id: i32,
    pub tool: ReadTool,
}

impl Binding {
    fn version_for(read: Option<&ReadBinding>) -> &'static str {
        match read.map(|read| read.tool.transport) {
            Some(ReadTransport::Sse) => SSE_VERSION,
            _ => VERSION,
        }
    }

    fn supported_version(&self) -> bool {
        self.version == Self::version_for(self.read.as_ref())
    }

    pub fn matches(&self, model: &wire::Model) -> bool {
        self.supported_version() && self.model_id == model.id && self.model_code == model.code
            && (self.media.is_none() || model.input_image)
    }
}

pub(super) enum Proof {
    Qualified(Binding),
    Unsupported,
    Busy,
}

/// Missing/unknown flags do not disable real application behavior.
async fn captures_are_off(tx: &mut Tx<'_>) -> Result<bool, Error> {
    let rows = query(
        "SELECT coalesce(lower(btrim(value)) IN ('false','0'),false) AS disabled
           FROM public.params WHERE name IN ('CONTACT_CAPTURE_ENABLED','MEMORY_CAPTURE_ENABLED','MEMORY_CONTEXT_ENABLED')
           ORDER BY name FOR SHARE",
    ).fetch_all(&mut **tx).await?;
    Ok(rows.len() == 3 && rows.iter().all(|row| row.try_get("disabled").unwrap_or(false)))
}

async fn has_skills(tx: &mut Tx<'_>, agent: i32) -> Result<bool, Error> {
    // The identical generic cascade. For personal/learned packages reject an
    // active assignment even if a separate runtime may find it unreadable.
    query_scalar(
        "SELECT EXISTS(SELECT 1 FROM public.skills s
          LEFT JOIN public.agent_skills a ON a.skill_id=s.id AND a.agent_id=$1
          LEFT JOIN public.agent_skill_categories c ON c.category_id=s.category_id AND c.agent_id=$1
          WHERE (s.owner_agent_id IS NULL AND s.enabled AND coalesce(a.active,c.active,s.global_enabled))
             OR (s.owner_agent_id=$1 AND a.active IS TRUE))",
    ).bind(agent).fetch_one(&mut **tx).await
}

async fn has_work(tx: &mut Tx<'_>, target: &Target) -> Result<bool, Error> {
    if has_pending_interaction(tx, target).await? { return Ok(true); }
    // The first cohort deliberately admits no room with linked workflow or
    // approval context. A catalog of currently visible tools is not proof of
    // absence of these obligations from an earlier ordinary turn.
    query_scalar(
        "SELECT EXISTS(
          SELECT 1 FROM public.conversation_rounds r WHERE r.room_id=$1::text::uuid AND (
            r.contact_authorization_pending OR r.status IN ('WAITING_APPROVAL','PAUSED')
            OR EXISTS(SELECT 1 FROM public.conversation_task_links t WHERE t.round_id=r.id)
            OR EXISTS(SELECT 1 FROM public.conversation_process_links p WHERE p.round_id=r.id)
            OR EXISTS(SELECT 1 FROM public.service_action_authorizations a
                 WHERE a.agent_id=$2 AND a.context_key='round:'||r.id::text
                   AND a.status IN ('pending','approved','executing','outcome_unknown'))))",
    ).bind(&target.room).bind(target.agent).fetch_one(&mut **tx).await
}

pub(super) async fn prove(tx: &mut Tx<'_>, ctx: &Context, media: Option<&MediaBinding>, role: Option<i32>) -> Result<Proof, Error> {
    // All unported explicit tokens are outside this first cohort. Reject the
    // broad superset before admission, without interpreting a fragment as intent.
    if ctx.prompt.contains('@') || !captures_are_off(tx).await? || has_work(tx, &ctx.target).await?
        || has_skills(tx, ctx.target.agent).await?
    {
        return Ok(Proof::Unsupported);
    }
    match (ctx.target.room_topic.as_deref(), ctx.topic.as_deref()) {
        (None, None) => {}
        (Some(topic), Some(frozen)) if topic == frozen => {
            if !query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT 1 FROM public.topics WHERE id=$1::text::uuid AND deleted_at IS NULL)
                 AND NOT EXISTS(SELECT 1 FROM public.documents WHERE topic_id=$1::text::uuid AND deleted_at IS NULL)",
            ).bind(topic).fetch_one(&mut **tx).await? {
                return Ok(Proof::Unsupported);
            }
        }
        _ => return Ok(Proof::Unsupported),
    }
    let Some(profile) = ctx.profile else { return Ok(Proof::Unsupported); };
    let profile = query_scalar::<_, i32>(
        "SELECT p.id FROM public.agents a JOIN public.llm_profiles p ON p.id=a.profile_id
         WHERE a.id=$1 AND p.id=$2 AND p.decision_llm_id IS NULL AND a.fallback_profile_id IS NULL
          AND NOT EXISTS(SELECT 1 FROM public.llm_profiles fallback WHERE fallback.is_default_fallback
                 AND fallback.id<>p.id AND fallback.text_low_llm_id IS DISTINCT FROM p.text_low_llm_id
                 AND fallback.text_low_llm_id IS NOT NULL)
         FOR SHARE OF a,p",
    ).bind(ctx.target.agent).bind(profile).fetch_optional(&mut **tx).await?;
    let Some(profile) = profile else { return Ok(Proof::Unsupported); };
    let read = match prove_text_profile(tx, ctx.target.agent).await? {
        Profile::Busy => return Ok(Proof::Busy),
        Profile::Unsupported => return Ok(Proof::Unsupported),
        Profile::Empty => None,
        Profile::OneRead(tool) if media.is_none() => {
            let Some(role_id) = role else { return Ok(Proof::Unsupported) };
            if !galaris_authorize::role_privileges::lock_effective_privilege(
                tx, ctx.target.requester, Some(role_id), "CHAT_SEND",
            ).await? {
                return Ok(Proof::Unsupported);
            }
            Some(ReadBinding { role_id, tool })
        }
        Profile::OneRead(_) => return Ok(Proof::Unsupported),
    };
    let Some(model) = wire::model(tx, Some(profile), false).await? else { return Ok(Proof::Unsupported); };
    if ctx.image.as_ref().map(|(_, uri)| uri) != media.map(|binding| &binding.uri)
        || (media.is_some() && !model.input_image)
    {
        return Ok(Proof::Unsupported);
    }
    Ok(Proof::Qualified(Binding {
        version: Binding::version_for(read.as_ref()).into(),
        model_id: model.id, model_code: model.code, media: media.cloned(), read,
    }))
}

pub(super) async fn decorate_prompt(tx: &mut Tx<'_>, ctx: &mut Context) -> Result<(), Error> {
    let rows = query(
        "SELECT name,value FROM public.params WHERE name IN ('ai.galaris-operating-prompt',
                'ai.conversation-executor-system-prompt','ai.conversation-action-policy')
         ORDER BY name FOR SHARE",
    ).fetch_all(&mut **tx).await?;
    let mut common = include_str!("../../core/params/prompt_defaults/ai.galaris-operating-prompt.md").trim().to_owned();
    let mut action = include_str!("../../core/params/prompt_defaults/ai.conversation-action-policy.md").trim().to_owned();
    let mut specific = String::new();
    for row in rows {
        let Some(value) = row.try_get::<Option<String>, _>("value")? else { continue; };
        match row.try_get::<&str, _>("name")? {
            "ai.galaris-operating-prompt" => common = value,
            "ai.conversation-executor-system-prompt" => specific = value,
            "ai.conversation-action-policy" if !value.trim().is_empty() => action = value,
            _ => {}
        }
    }
    if let Some(topic) = &ctx.topic {
        let topic = query("SELECT title,description FROM public.topics WHERE id=$1::text::uuid AND deleted_at IS NULL FOR SHARE")
            .bind(topic).fetch_one(&mut **tx).await?;
        ctx.instructions.push_str(&format!(
            "\nCurrent pinned Topic: {}\n{}",
            topic.try_get::<&str, _>("title")?, topic.try_get::<&str, _>("description")?,
        ));
    }
    ctx.instructions.push_str(&format!("\n{}\n{}\n{}", common.trim(), specific.trim(), action.trim()));
    if let Some(first) = ctx.history.as_array_mut().and_then(|history| history.first_mut()) {
        first["content"] = json!(ctx.instructions);
    }
    Ok(())
}

pub(super) async fn persisted(
    tx: &mut Tx<'_>, round: &str, fresh_input: Option<&str>,
) -> Result<Option<Option<Binding>>, Error> {
    let rows = query(
        "SELECT m.id::text, m.metadata->$3::text AS bound
         FROM public.conversation_round_messages l JOIN public.messenger_messages m ON m.id=l.message_id
         WHERE l.round_id=$1::text::uuid AND l.role='input'
           AND ($2::text IS NULL OR m.id<>$2::text::uuid) ORDER BY l.sequence LIMIT 25 FOR SHARE OF m,l",
    ).bind(round).bind(fresh_input).bind(MARKER).fetch_all(&mut **tx).await?;
    if rows.len() > 24 { return Ok(None); }
    let mut existing = None;
    for row in rows {
        let value: Option<Value> = row.try_get("bound")?;
        let Some(binding) = value.and_then(|value| serde_json::from_value::<Binding>(value).ok())
            .filter(|value| value.supported_version() && value.model_id > 0 && !value.model_code.is_empty())
        else { return Ok(None); };
        if existing.as_ref().is_some_and(|existing| existing != &binding) { return Ok(None); }
        existing = Some(binding);
    }
    Ok(Some(existing))
}

pub(super) async fn persist(
    tx: &mut Tx<'_>, round: &str, input: &str, binding: &Binding,
) -> Result<bool, Error> {
    let changed = query_scalar::<_, bool>(
        "UPDATE public.messenger_messages m SET metadata = m.metadata || $3
         FROM public.conversation_rounds r JOIN public.conversation_round_messages link ON link.round_id=r.id
         WHERE m.id=$1::text::uuid AND r.id=$2::text::uuid AND link.message_id=m.id AND link.role='input'
           AND r.status='FROZEN' AND NOT r.response_only AND m.platform='internal'
           AND m.direction='inbound' AND m.status='admitted' AND NOT m.metadata ? $4
         RETURNING true",
    ).bind(input).bind(round).bind(json!({(MARKER):binding})).bind(MARKER)
        .fetch_optional(&mut **tx).await?;
    Ok(changed == Some(true))
}
