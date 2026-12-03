//! Proof of the existing normal human dialogue policy for one closed catalogue.

use galaris_authorize::role_privileges::lock_effective_privilege;
use galaris_database::{Error, Row, query, query_scalar};
use galaris_messenger::standalone_room_write::{has_pending_interaction, sole_pending_topic_for_input};
use galaris_services::conversation_catalog::{
    LocalReadBinding, LocalReadKind, Profile, ReadTool, TaskAsk, project_local_reads,
    prove_text_profile,
};
use galaris_services::mcp_read::ReadTransport;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{Context, Tx, dispatch, wire};
use crate::chat_task_proposal::{AccountState, task_account, account_witness};

pub(super) const MARKER: &str = "standalone_conversation_text";
const VERSION: &str = "local-text/v1";
const SSE_VERSION: &str = "local-text/sse-read-v1";
const TASK_VERSION: &str = "local-text/task-ask-v1";
const ANTHROPIC_VERSION: &str = "local-text/anthropic-chat-v1";
const ANTHROPIC_SSE_VERSION: &str = "local-text/anthropic-sse-read-v1";
const ANTHROPIC_HTTP_VERSION: &str = "local-text/anthropic-http-read-v1";
const ANTHROPIC_SERIAL_HTTP_VERSION: &str = "local-text/anthropic-http-serial-read-v1";
const DEEPSEEK_VERSION: &str = "local-text/deepseek-chat-v1";
const GEMINI_VERSION: &str = "local-text/gemini-chat-v1";
const OPENROUTER_VERSION: &str = "local-text/openrouter-v1";
const DOCUMENTATION_VERSION: &str = "local-text/openrouter-documentation-v1";
const DECISION_VERSION: &str = "local-text/openrouter-decision-v1";
const DECISION_DOCUMENTATION_VERSION: &str = "local-text/openrouter-decision-documentation-v1";
const TOOL_SET_VERSION: &str = "local-text/openrouter-local-tools-v1";
const STANDBY_VERSION: &str = "local-text/deepseek-standby-v1";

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
    inherited_profile: Option<i32>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub capture: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media: Option<MediaBinding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read: Option<ReadBinding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_read: Option<LocalReadBinding>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub task_reads: Vec<LocalReadBinding>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub directory_reads: Vec<crate::agent_directory_tools::Binding>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub messenger_reads: Vec<super::catalogue::MessengerBinding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skills: Option<super::skills::Binding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory: Option<super::memory::Witness>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision: Option<dispatch::Binding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<TaskBinding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    anthropic: Option<[u8;32]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    deepseek: Option<[u8;32]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    gemini: Option<[u8;32]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    openrouter: Option<OpenRouterBinding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub standby: Option<StandbyBinding>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct StandbyBinding {
    pub origin: wire::StandbyOrigin,
    role_id: Option<i32>,
    witness: [u8; 32],
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(super) struct ReadBinding {
    pub role_id: i32,
    pub tool: ReadTool,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(super) struct TaskBinding {
    pub role_id: i32,
    pub tool: TaskAsk,
    pub account_witness: [u8; 32],
    pub model_witness: [u8; 32],
    pub authorization_version: i32,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct OpenRouterBinding {
    role_id: Option<i32>,
    witness: [u8; 32],
}

impl Binding {
    fn version_for(read: Option<&ReadBinding>, task: bool, closed_chat: Option<wire::ClosedChat>) -> &'static str {
        match closed_chat {
            Some(wire::ClosedChat::Anthropic) => return match read.map(|read| read.tool.transport) {
                Some(ReadTransport::Sse) => ANTHROPIC_SSE_VERSION,
                Some(ReadTransport::Streamable) => ANTHROPIC_SERIAL_HTTP_VERSION,
                None => ANTHROPIC_VERSION,
            },
            Some(wire::ClosedChat::DeepSeek) => return DEEPSEEK_VERSION,
            Some(wire::ClosedChat::Gemini) => return GEMINI_VERSION,
            Some(wire::ClosedChat::OpenRouter) => return OPENROUTER_VERSION,
            None => {}
        }
        if task { return TASK_VERSION; }
        match read.map(|read| read.tool.transport) {
            Some(ReadTransport::Sse) => SSE_VERSION,
            _ => VERSION,
        }
    }

    fn supported_version(&self) -> bool {
        if self.inherited_profile.is_some_and(|id| id <= 0) { return false; }
        if (!self.task_reads.is_empty() || !self.directory_reads.is_empty() || !self.messenger_reads.is_empty()) && self.skills.is_none() { return false; }
        if self.memory.is_some() && self.skills.is_none() { return false; }
        if self.skills.is_some() {
            let Some(sealed) = &self.openrouter else { return false; };
            return self.version == TOOL_SET_VERSION
                && self.closed_chat() == Some(wire::ClosedChat::OpenRouter)
                && sealed.role_id.is_none_or(|id| id > 0)
                && self.media.is_none() && self.read.is_none() && self.task.is_none() && self.standby.is_none()
                && self.local_read.as_ref().is_none_or(|read| read.kind == LocalReadKind::DocumentationCatalog)
                && self.task_reads.iter().all(|read| matches!(read.kind, LocalReadKind::TaskGet | LocalReadKind::TaskList))
                && self.task_reads.windows(2).all(|pair| pair[0].kind < pair[1].kind)
                && self.directory_reads.iter().all(|read| read.policy_state == galaris_services::function_policy::State::Enabled)
                && self.directory_reads.windows(2).all(|pair| pair[0].kind.name() < pair[1].kind.name())
                && self.messenger_reads.windows(2).all(|pair| pair[0].kind.name() < pair[1].kind.name())
                && self.decision.as_ref().is_none_or(|decision| decision.valid()
                    && decision.role_id == sealed.role_id
                    && self.inherited_profile.is_none_or(|id| id == decision.decision.profile_id)
                    && decision.fallback.as_ref().is_none_or(|fallback| fallback.model_id == self.model_id));
        }
        if let Some(decision) = &self.decision {
            let version = if self.local_read.is_some() { DECISION_DOCUMENTATION_VERSION } else { DECISION_VERSION };
            return self.version == version && decision.valid()
                && self.closed_chat() == Some(wire::ClosedChat::OpenRouter)
                && self.openrouter.as_ref().is_some_and(|text| text.role_id == decision.role_id)
                && self.inherited_profile.is_none_or(|id| id == decision.decision.profile_id)
                && decision.fallback.as_ref().is_none_or(|fallback| fallback.model_id == self.model_id)
                && self.media.is_none() && self.read.is_none() && self.task.is_none()
                && self.local_read.as_ref().is_none_or(|read| read.kind == LocalReadKind::DocumentationCatalog)
                && self.standby.is_none();
        }
        if let Some(read) = &self.local_read {
            return self.version == DOCUMENTATION_VERSION
                && read.kind == LocalReadKind::DocumentationCatalog
                && self.closed_chat() == Some(wire::ClosedChat::OpenRouter)
                && self.media.is_none() && self.read.is_none() && self.task.is_none()
                && self.standby.is_none()
                && self.openrouter.as_ref().is_some_and(|seal| seal.role_id.is_none_or(|id| id > 0));
        }
        if let Some(standby) = &self.standby {
            return self.version == STANDBY_VERSION
                && self.media.is_none() && self.read.is_none() && self.task.is_none()
                && self.anthropic.is_none() && self.deepseek.is_none() && self.gemini.is_none() && self.openrouter.is_none()
                && standby.role_id.is_none_or(|id| id > 0)
                && standby.origin.primary_model > 0 && standby.origin.primary_model != self.model_id
                && standby.origin.primary_profile > 0 && standby.origin.fallback_profile > 0
                && standby.origin.primary_profile != standby.origin.fallback_profile;
        }
        [self.anthropic, self.deepseek, self.gemini, self.openrouter.as_ref().map(|seal| seal.witness)]
            .into_iter().flatten().count() <= 1
            && (self.version == Self::version_for(self.read.as_ref(), self.task.is_some(), self.closed_chat())
                || (self.version == ANTHROPIC_HTTP_VERSION && self.closed_chat() == Some(wire::ClosedChat::Anthropic)
                    && self.read.as_ref().is_some_and(|read| read.tool.transport == ReadTransport::Streamable)))
            && (self.closed_chat().is_none() || (self.task.is_none() && self.media.is_none()
                && (self.read.is_none() || self.closed_chat() == Some(wire::ClosedChat::Anthropic))))
            && self.openrouter.as_ref().is_none_or(|sealed| sealed.role_id.is_none_or(|id| id > 0))
            && (self.task.is_none() || (self.media.is_none() && self.read.is_none()))
    }

    pub fn role(&self) -> Option<i32> {
        self.read.as_ref().map(|read| read.role_id).or_else(|| self.task.as_ref().map(|task| task.role_id))
            .or_else(|| self.standby.as_ref().and_then(|standby| standby.role_id))
            .or_else(|| self.openrouter.as_ref().and_then(|sealed| sealed.role_id))
    }

    pub(super) fn serial_read(&self) -> bool { self.version == ANTHROPIC_SERIAL_HTTP_VERSION }

    pub(super) fn serial_tool_budget(&self) -> bool { self.serial_read() || self.skills.is_some() }

    pub(super) fn matches_reproof(&self, current: &Self) -> bool {
        // Admission uses the serial profile for fresh Sonnet HTTP rounds.
        // In-flight older markers retain their exact single-read journal and slots.
        if self.version == ANTHROPIC_HTTP_VERSION && current.serial_read() {
            let mut current = current.clone();
            current.version = self.version.clone();
            return self == &current;
        }
        self == current
    }

    pub(super) fn closed_chat(&self) -> Option<wire::ClosedChat> {
        match (self.anthropic.is_some(), self.deepseek.is_some(), self.gemini.is_some(), self.openrouter.is_some()) {
            (true, false, false, false) => Some(wire::ClosedChat::Anthropic),
            (false, true, false, false) => Some(wire::ClosedChat::DeepSeek),
            (false, false, true, false) => Some(wire::ClosedChat::Gemini),
            (false, false, false, true) => Some(wire::ClosedChat::OpenRouter),
            _ => None,
        }
    }

    pub(super) fn sealed_text(&self) -> bool {
        self.closed_chat().is_some() || self.standby.is_some()
    }

    pub fn matches(&self, model: &wire::Model) -> bool {
        self.supported_version() && self.model_id == model.id && self.model_code == model.code
            && self.closed_chat() == model.closed_chat()
            && self.anthropic.or(self.deepseek).or(self.gemini).or_else(|| self.openrouter.as_ref().map(|seal| seal.witness))
                .is_none_or(|fingerprint| fingerprint == wire::tool::model_witness(model))
            && (self.media.is_none() || model.input_image)
            && self.task.as_ref().is_none_or(|task| task.model_witness == wire::tool::model_witness(model))
            && self.standby.as_ref().is_none_or(|standby| standby.witness == wire::tool::model_witness(model))
    }
}

pub(super) enum Proof {
    Qualified(Binding),
    Unsupported,
    Busy,
}

/// Missing/unknown flags do not disable real application behavior.
/// With capture enabled, only a round positively excluded by the current
/// Dream source policy can proceed without a capture consumer. A later Topic
/// assignment can still make the round eligible for Dream.
async fn memory_context_policy(tx: &mut Tx<'_>, ctx: &Context) -> Result<Option<bool>, Error> {
    use galaris_dream::conversation_capture_obligation::{LiveText, Obligation, Phase, live_text};

    let rows = query(
        "SELECT name,lower(btrim(value)) AS value
           FROM public.params WHERE name IN ('DREAM_ENABLED','MEMORY_CAPTURE_ENABLED','MEMORY_CONTEXT_ENABLED')
           ORDER BY name FOR SHARE",
    ).fetch_all(&mut **tx).await?;
    let mut capture = None;
    let mut context = None;
    for row in &rows {
        match row.try_get::<&str,_>("name")? {
            "MEMORY_CAPTURE_ENABLED" => capture = row.try_get::<Option<&str>,_>("value")?,
            "MEMORY_CONTEXT_ENABLED" => context = row.try_get::<Option<&str>,_>("value")?,
            _ => {}
        }
    }
    let use_memory = match context {
        Some("false" | "0") => false,
        Some("true" | "1") => true,
        _ => return Ok(None),
    };
    let can_continue = match capture {
        Some("false" | "0") => true,
        Some("true" | "1") => live_text(tx, LiveText {
            round: &ctx.round,
            room: &ctx.target.room,
            anchor: &ctx.anchor_id,
            agent: ctx.target.agent,
            requester: ctx.target.requester,
            phase: Phase::BeforeDelivery,
        }).await? == Obligation::Ineligible,
        _ => false,
    };
    if !can_continue {
        return Ok(None);
    }
    Ok(Some(use_memory))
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

async fn has_work(tx: &mut Tx<'_>, ctx: &Context) -> Result<bool, Error> {
    let target = &ctx.target;
    if has_pending_interaction(tx, target).await? {
        let Some(choice) = sole_pending_topic_for_input(tx, target, &ctx.anchor_id).await? else { return Ok(true); };
        if !galaris_dream::topic_choice::proves_message_proposal(&mut **tx, &target.room, &choice, target.agent, target.requester).await? {
            return Ok(true);
        }
    }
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
    use galaris_contact::capture::{Preparation, prepare};
    let capture = match prepare(&mut **tx, &ctx.inputs).await? {
        Preparation::Observations(_) if ctx.inputs.len() == 1 => true,
        Preparation::Disabled | Preparation::Empty if !ctx.prompt.contains('@') => false,
        _ => return Ok(Proof::Unsupported),
    };
    // A supported email observation grants no other capability. Recall and
    // every mounted tool must have independent proofs.
    let Some(use_memory) = memory_context_policy(tx, ctx).await? else { return Ok(Proof::Unsupported); };
    if has_work(tx, ctx).await? {
        return Ok(Proof::Unsupported);
    }
    let skills = if has_skills(tx, ctx.target.agent).await? {
        match super::skills::prove(tx, ctx.target.agent).await? {
            super::skills::Admission::Skills(binding) => Some(binding),
            super::skills::Admission::Busy => return Ok(Proof::Busy),
            super::skills::Admission::Empty | super::skills::Admission::Unsupported => return Ok(Proof::Unsupported),
        }
    } else { None };
    if use_memory && (skills.is_none() || ctx.inputs.len() != 1 || media.is_some() || ctx.image.is_some()) {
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
    let settings = query(
        "SELECT a.fallback_profile_id, p.decision_llm_id,
          EXISTS(SELECT 1 FROM public.llm_profiles fallback WHERE fallback.is_default_fallback
                 AND fallback.id<>p.id AND fallback.text_low_llm_id IS DISTINCT FROM p.text_low_llm_id
                 AND fallback.text_low_llm_id IS NOT NULL) AS has_default
         FROM public.agents a CROSS JOIN public.llm_profiles p
         WHERE a.id=$1 AND p.id=$2
           AND a.profile_id IS NOT DISTINCT FROM $3::integer
         FOR SHARE OF a,p",
    ).bind(ctx.target.agent).bind(profile).bind(ctx.inherited_profile.is_none().then_some(profile))
        .fetch_optional(&mut **tx).await?;
    let Some(settings) = settings else { return Ok(Proof::Unsupported); };
    if let Some(inherited) = ctx.inherited_profile
        && wire::current_chat_profile(tx, true).await? != Some(inherited)
    {
        return Ok(Proof::Busy);
    }
    let explicit_fallback: Option<i32> = settings.try_get("fallback_profile_id")?;
    let decision_id: Option<i32> = settings.try_get("decision_llm_id")?;
    let catalogue = prove_text_profile(tx, ctx.target.agent).await?;
    if matches!(&catalogue, Profile::Busy) { return Ok(Proof::Busy); }
    let (local_read, task_reads, directory_reads, messenger_reads) = if media.is_none() && ctx.image.is_none()
        && matches!(&catalogue, Profile::Unsupported)
    {
        if skills.is_none() {
            let scope = super::catalogue::scope(&ctx.target);
            let Some(projected) = project_local_reads(tx, &scope).await? else { return Ok(Proof::Busy); };
            (projected.sole_read(LocalReadKind::DocumentationCatalog).map(|offer| offer.binding.clone()), Vec::new(), Vec::new(), Vec::new())
        } else {
            match super::catalogue::project(tx, &ctx.target).await? {
                super::catalogue::Projection::Busy => return Ok(Proof::Busy),
                super::catalogue::Projection::Incomplete => return Ok(Proof::Unsupported),
                super::catalogue::Projection::Ready(surface) => (
                    surface.documentation.map(|offer| offer.binding),
                    surface.tasks.into_iter().map(|offer| offer.binding).collect(),
                    surface.directory.into_iter().map(|offer| offer.binding).collect(),
                    surface.messenger.into_iter().map(|offer| offer.binding).collect(),
                ),
            }
        }
    } else { (None, Vec::new(), Vec::new(), Vec::new()) };
    let has_mounted_local = local_read.is_some() || !task_reads.is_empty() || !directory_reads.is_empty() || !messenger_reads.is_empty();
    if explicit_fallback.is_some() || settings.try_get::<bool, _>("has_default")? {
        if skills.is_some() || decision_id.is_some() || !matches!(&catalogue, Profile::Empty) || media.is_some() || ctx.image.is_some() {
            return Ok(Proof::Unsupported);
        }
        if !fence_default_standby(tx).await? { return Ok(Proof::Busy); }
        if !lock_effective_privilege(tx, ctx.target.requester, role, "CHAT_SEND").await? {
            return Ok(Proof::Unsupported);
        }
        let Some(selection) = wire::text_standby(tx, profile, explicit_fallback, false).await? else {
            return Ok(Proof::Unsupported);
        };
        let witness = wire::tool::model_witness(&selection.model);
        return Ok(Proof::Qualified(Binding {
            version: STANDBY_VERSION.into(), model_id: selection.model.id, model_code: selection.model.code,
            inherited_profile: ctx.inherited_profile, capture,
            media: None, read: None, local_read: None, task_reads, directory_reads, messenger_reads, skills: None, memory: None, decision: None, task: None, anthropic: None, deepseek: None, gemini: None, openrouter: None,
            standby: Some(StandbyBinding { origin: selection.origin, role_id: role, witness }),
        }));
    }
    let mounted_read = matches!(&catalogue, Profile::OneRead(_));
    let model = if media.is_none() && (matches!(&catalogue, Profile::Empty) || mounted_read || has_mounted_local) {
        wire::normal_text_model(tx, profile, false).await?
    } else {
        wire::model(tx, Some(profile), false).await?
    };
    let Some(model) = model else {
        return Ok(if matches!(catalogue, Profile::Busy) { Proof::Busy } else { Proof::Unsupported });
    };
    if skills.is_some() && (model.closed_chat() != Some(wire::ClosedChat::OpenRouter)
        || media.is_some() || ctx.image.is_some() || (!has_mounted_local && !matches!(&catalogue, Profile::Empty)))
    {
        return Ok(Proof::Unsupported);
    }
    if local_read.is_some() && model.closed_chat() != Some(wire::ClosedChat::OpenRouter) {
        return Ok(Proof::Unsupported);
    }
    if matches!(model.closed_chat(), Some(wire::ClosedChat::DeepSeek | wire::ClosedChat::Gemini | wire::ClosedChat::OpenRouter)) {
        if mounted_read { return Ok(Proof::Unsupported); }
        // A profile writer may already hold the singleton and wait for an
        // Agent row we read above. Do not wait on it with our row locks held.
        if !fence_default_standby(tx).await? { return Ok(Proof::Busy); }
        let has_secondary: bool = query_scalar(
            "SELECT EXISTS(SELECT 1 FROM public.llm_profiles WHERE is_default_fallback
              AND id<>$1 AND text_low_llm_id IS NOT NULL AND text_low_llm_id<>$2)",
        ).bind(profile).bind(model.id).fetch_one(&mut **tx).await?;
        if has_secondary { return Ok(Proof::Unsupported); }
    }
    let openrouter = if model.closed_chat() == Some(wire::ClosedChat::OpenRouter) {
        if !matches!(&catalogue, Profile::Empty) && !has_mounted_local { return Ok(Proof::Unsupported); }
        for privilege in ["CHAT_ACCESS", "CHAT_SEND"] {
            if !galaris_authorize::role_privileges::lock_effective_privilege(
                tx, ctx.target.requester, role, privilege,
            ).await? { return Ok(Proof::Unsupported); }
        }
        Some(OpenRouterBinding { role_id: role, witness: wire::tool::model_witness(&model) })
    } else { None };
    let decision = if let Some(decision_id) = decision_id {
        use galaris_llm::standalone_decision as decision_wire;
        if openrouter.is_none() || (!matches!(&catalogue, Profile::Empty) && !has_mounted_local) || media.is_some() || ctx.image.is_some()
            || !dispatch::active_work_is_empty(tx, ctx.target.agent).await?
        {
            return Ok(Proof::Unsupported);
        }
        let Some(chosen) = decision_wire::model(tx, profile, false).await? else { return Ok(Proof::Unsupported); };
        if chosen.binding().model_id != decision_id { return Ok(Proof::Unsupported); }
        let fallback = if chosen.binding().allow_text_fallback {
            let Some(chosen) = decision_wire::fallback::model(tx, profile, false).await? else { return Ok(Proof::Unsupported); };
            if chosen.binding().model_id != model.id { return Ok(Proof::Unsupported); }
            Some(chosen)
        } else { None };
        let Some(witness) = dispatch::Binding::new(role, chosen.binding(), fallback.as_ref().map(|model| model.binding()))
            else { return Ok(Proof::Unsupported); };
        Some(witness)
    } else { None };
    let (read, task) = match catalogue {
        Profile::Busy => return Ok(Proof::Busy),
        Profile::Unsupported if has_mounted_local => (None, None),
        Profile::Unsupported => return Ok(Proof::Unsupported),
        Profile::Empty => (None, None),
        Profile::OneRead(tool) if media.is_none() => {
            let Some(role_id) = role else { return Ok(Proof::Unsupported) };
            if !galaris_authorize::role_privileges::lock_effective_privilege(
                tx, ctx.target.requester, Some(role_id), "CHAT_SEND",
            ).await? {
                return Ok(Proof::Unsupported);
            }
            (Some(ReadBinding { role_id, tool }), None)
        }
        Profile::OneRead(_) => return Ok(Proof::Unsupported),
        Profile::OneTaskAsk(tool) if media.is_none() => {
            let Some(role_id) = role else { return Ok(Proof::Unsupported); };
            for privilege in ["CHAT_ACCESS", "CHAT_SEND", "PERMISSION_DECIDE"] {
                if !galaris_authorize::role_privileges::lock_effective_privilege(
                    tx, ctx.target.requester, Some(role_id), privilege,
                ).await? { return Ok(Proof::Unsupported); }
            }
            let version = query_scalar("SELECT authorization_version FROM public.agents
                WHERE id=$1 AND user_id=$2 AND deleted_at IS NULL AND agent_driver='internal' FOR SHARE")
                .bind(ctx.target.agent).bind(ctx.target.requester).fetch_optional(&mut **tx).await?;
            let Some(authorization_version) = version else { return Ok(Proof::Unsupported); };
            let account = task_account(tx, ctx.target.agent).await?;
            let account_witness = match account {
                AccountState::Bound { service, connection, configuration, policy_source }
                    if service == tool.service_id && connection == tool.connection_id => {
                        account_witness(&configuration, policy_source)
                    }
                AccountState::Busy => return Ok(Proof::Busy),
                _ => return Ok(Proof::Unsupported),
            };
            (None, Some(TaskBinding { role_id, tool, account_witness,
                model_witness: wire::tool::model_witness(&model), authorization_version }))
        }
        Profile::OneTaskAsk(_) => return Ok(Proof::Unsupported),
    };
    if ctx.image.as_ref().map(|(_, uri)| uri) != media.map(|binding| &binding.uri)
        || (media.is_some() && !model.input_image)
    {
        return Ok(Proof::Unsupported);
    }
    let closed = model.closed_chat();
    let anthropic = (closed == Some(wire::ClosedChat::Anthropic)).then(|| wire::tool::model_witness(&model));
    let deepseek = (closed == Some(wire::ClosedChat::DeepSeek)).then(|| wire::tool::model_witness(&model));
    let gemini = (closed == Some(wire::ClosedChat::Gemini)).then(|| wire::tool::model_witness(&model));
    let memory = if use_memory {
        match super::memory::prepare(tx, &ctx.target, &ctx.round, &ctx.anchor_id, &ctx.prompt).await? {
            super::memory::Outcome::Ready(materialized) => Some(materialized.witness),
            super::memory::Outcome::Busy => return Ok(Proof::Busy),
            super::memory::Outcome::Unsupported => return Ok(Proof::Unsupported),
        }
    } else { None };
    Ok(Proof::Qualified(Binding {
        version: if skills.is_some() { TOOL_SET_VERSION } else { match (local_read.is_some(), decision.is_some()) {
            (true, true) => DECISION_DOCUMENTATION_VERSION,
            (true, false) => DOCUMENTATION_VERSION,
            (false, true) => DECISION_VERSION,
            (false, false) => Binding::version_for(read.as_ref(), task.is_some(), closed),
        }}.into(),
        model_id: model.id, model_code: model.code, inherited_profile: ctx.inherited_profile, capture,
        media: media.cloned(), read, local_read, task_reads, directory_reads, messenger_reads, skills, memory, decision, task, anthropic, deepseek, gemini, openrouter,
        standby: None,
    }))
}

async fn fence_default_standby(tx: &mut Tx<'_>) -> Result<bool, Error> {
    // A profile writer may hold the singleton while waiting for an Agent row
    // already held by the round. Never wait on it with our row locks held.
    query_scalar("SELECT pg_try_advisory_xact_lock_shared(hashtext('app.llm.default-fallback-profile'))")
        .fetch_one(&mut **tx).await
}

/// Called only after proving the whole round again in this write transaction.
/// These locks keep both model/provider rows unchanged through reservation.
pub(super) async fn lock_standby(
    tx: &mut Tx<'_>, context: &Context, expected: &StandbyBinding,
) -> Result<Option<wire::TextStandby>, Error> {
    if context.profile != Some(expected.origin.primary_profile) { return Ok(None); }
    let Some(explicit_fallback) = query_scalar::<_, Option<i32>>(
        "SELECT fallback_profile_id FROM public.agents WHERE id=$1 AND profile_id IS NOT DISTINCT FROM $2::integer
         AND agent_driver='internal' AND deleted_at IS NULL FOR SHARE",
    ).bind(context.target.agent)
        .bind(context.inherited_profile.is_none().then_some(expected.origin.primary_profile))
        .fetch_optional(&mut **tx).await?
    else { return Ok(None); };
    Ok(wire::text_standby(tx, expected.origin.primary_profile, explicit_fallback, true).await?
        .filter(|selection| selection.origin == expected.origin))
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
