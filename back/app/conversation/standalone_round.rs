//! Autonomous local Chat for explicit Respond or a proved empty normal catalogue.

#[path = "normal_round.rs"]
mod normal;
#[path = "standalone_round_attachment.rs"]
pub mod attachment;
#[path = "standalone_round_mcp.rs"]
mod mcp;

use std::time::Duration;

use galaris_database::{Error, PgPool, Postgres, Row, Settings, Transaction, query, query_scalar};
use galaris_llm::standalone_conversation::{self as wire, Receipt};
use galaris_messenger::{
    contact_access::{ContactCatalog, InboundVerdict},
    standalone_room_read::native_chat_globally_enabled,
    standalone_room_write::{Target, lock_target, stage_round_reply},
};
use galaris_params::ParameterEncryption;
use serde_json::{Value, json};
use tokio::{sync::watch, time};

use crate::{ConversationAuthorization, scheduler_storage as scheduler, turn_admission::bind_plain_round};

type Tx<'a> = Transaction<'a, Postgres>;
pub(crate) const OWNER: &str = "standalone-chat/v1";
const LEASE_SECONDS: i32 = 45;
const POLL: Duration = Duration::from_millis(300);
const CAPACITY_WAIT: Duration = Duration::from_secs(8);
const MAX_TRANSCRIPT_BYTES: usize = 64 * 1024;
const UNUSABLE: &str = "The Conversation provider request did not leave a usable receipt. It was not replayed.";
const LOST_SCOPE: &str = "The local Chat round is no longer authorized for this reply.";

struct Claim {
    id: String,
    lease: String,
    room: String,
    agent: i32,
    requester: i32,
    normal: Option<normal::Binding>,
}

struct Context {
    target: Target,
    profile: Option<i32>,
    topic: Option<String>,
    anchor: String,
    prompt: String,
    instructions: String,
    history: Value,
    image: Option<(usize, String)>,
}

async fn target(tx: &mut Tx<'_>, requester: i32, room: &str) -> Result<Option<Target>, Error> {
    let target = lock_target(tx, requester, room).await?;
    let Some(target) = target.filter(|item| item.active) else { return Ok(None) };
    if !native_chat_globally_enabled(&mut **tx).await?
        || query_scalar::<_, bool>("SELECT true FROM public.users WHERE id=$1 AND is_active FOR SHARE")
            .bind(requester).fetch_optional(&mut **tx).await?.is_none()
    {
        return Ok(None);
    }
    Ok(Some(target))
}

async fn identity(tx: &mut Tx<'_>, id: &str) -> Result<Option<(String, i32)>, Error> {
    let row = query("SELECT room_id::text, requester_user_id FROM public.conversation_rounds WHERE id=$1::text::uuid")
        .bind(id).fetch_optional(&mut **tx).await?;
    let Some(row) = row else { return Ok(None) };
    let Some(requester) = row.try_get("requester_user_id")? else { return Ok(None) };
    Ok(Some((row.try_get("room_id")?, requester)))
}

async fn context(tx: &mut Tx<'_>, id: &str, target: Target) -> Result<Option<Context>, Error> {
    context_for(tx, id, target, false).await
}

async fn context_for(tx: &mut Tx<'_>, id: &str, target: Target, read: bool) -> Result<Option<Context>, Error> {
    let config = query(
        "SELECT a.profile_id, a.first_name, a.last_name, a.job_title,
                left(a.personality,4096) AS personality, left(a.job_description,4096) AS job_description,
                r.language, r.topic_id::text AS topic, r.response_only
         FROM public.conversation_rounds r JOIN public.agents a ON a.id=$2 AND a.deleted_at IS NULL
         WHERE r.id=$1::text::uuid AND r.room_id=$3::text::uuid AND r.requester_user_id=$4
           AND r.driver_code='internal' AND r.voice_session_id IS NULL
           AND r.delivery_state='PENDING'
           AND (($5 AND NOT r.response_only) OR (NOT r.effect_started AND r.encrypted_checkpoint IS NULL))
           AND r.contact_permission_key IS NULL AND NOT r.contact_authorization_pending
           AND r.control_action IS NULL AND r.process_launch_admission IS NULL AND r.process_preparations IS NULL
           AND NOT EXISTS(SELECT 1 FROM public.deep_room_modes d WHERE d.room_id=r.room_id AND d.enabled)
           AND NOT EXISTS(
               SELECT 1 FROM public.deep_sessions d
               JOIN public.deep_submissions pending ON pending.session_id=d.id
               WHERE d.room_id=r.room_id AND d.closed_at IS NULL
                 AND pending.state IN ('queued','running','steering','waiting_approval')
           )
         FOR NO KEY UPDATE OF r FOR SHARE OF a",
    ).bind(id).bind(target.agent).bind(&target.room).bind(target.requester).bind(read).fetch_optional(&mut **tx).await?;
    let Some(config) = config else { return Ok(None) };
    let catalog: ContactCatalog = serde_json::from_value(wire::internal_contact_catalog())
        .map_err(|_| Error::Protocol("invalid native Chat contact policy".into()))?;
    if crate::contact_gate::authorize(tx, &catalog, id, &target.room, Some(target.agent), None).await?
        != InboundVerdict::Allowed
    {
        return Ok(None);
    }
    // Validate all round inputs, not merely the anchor. Input controls, editor
    // contexts and files belong to other Conversation profiles.
    let inputs = query(
        "SELECT m.id::text, m.remote_message_id, m.journal_position,
            CASE WHEN l.consumed_at IS NULL AND m.deleted_at IS NULL AND m.status='admitted'
               AND m.platform='internal' AND m.direction='inbound' AND m.connection_id=$2 AND m.service_id=$3
               AND m.messenger_room_id=$4::text::uuid AND m.requester_user_id=$5
               AND m.sender_messenger_user_id=$6::text::uuid AND m.user_id=$7
               AND btrim(m.text) <> '' AND m.attachments='[]'::jsonb
               AND NOT EXISTS (SELECT 1 FROM public.messenger_message_files f WHERE f.message_id=m.id)
               AND NOT m.metadata ?| ARRAY['displayed_document_uri','document_focus','repository_context',
                                          'process_editor_context','chat_editor_tool_surface','chat_desktop_screen_source',
                                          'task_requested','task_reasoning_effort']
               AND m.metadata->'chat_expected_deep' IS DISTINCT FROM 'true'::jsonb
               THEN left(m.text,65536) END AS text
         FROM public.conversation_round_messages l JOIN public.messenger_messages m ON m.id=l.message_id
         WHERE l.round_id=$1::text::uuid AND l.role='input'
         ORDER BY l.sequence LIMIT 25 FOR SHARE OF l,m",
    ).bind(id).bind(target.connection).bind(target.service).bind(&target.room).bind(target.requester)
        .bind(&target.human_id).bind(&target.human_external).fetch_all(&mut **tx).await?;
    let Some(last) = inputs.last() else { return Ok(None) };
    if inputs.len() > 24 { return Ok(None); }
    let mut prompt = String::new();
    for row in &inputs {
        let Some(text) = row.try_get::<Option<&str>, _>("text")? else { return Ok(None) };
        if prompt.len() + text.len() + 1 > MAX_TRANSCRIPT_BYTES { return Ok(None); }
        if !prompt.is_empty() { prompt.push('\n'); }
        prompt.push_str(text);
    }
    let position: Option<i64> = last.try_get("journal_position")?;
    let Some(position) = position else { return Ok(None) };
    let anchor: String = last.try_get("remote_message_id")?;
    let history = query(
        "SELECT m.id::text, m.direction, left(m.text,65536) AS text, octet_length(m.text) AS bytes,
            CASE WHEN m.direction='inbound' THEN m.requester_user_id=$4 AND m.sender_messenger_user_id=$5::text::uuid
                 ELSE m.sender_messenger_user_id=$6::text::uuid END AS actor,
            m.metadata->'resource_uris' AS resources,
            m.attachments='[]'::jsonb
              AND NOT EXISTS (SELECT 1 FROM public.messenger_message_files f WHERE f.message_id=m.id) AS plain
         FROM public.messenger_messages m
         WHERE m.messenger_room_id=$1::text::uuid AND m.connection_id=$2 AND m.service_id=$3
           AND m.platform='internal' AND m.deleted_at IS NULL AND m.journal_position <= $7
           AND ((m.direction='inbound' AND m.status='admitted') OR (m.direction='outbound' AND m.status IN ('accepted','sent')))
           AND m.metadata->'conversation_output_pending' IS DISTINCT FROM 'true'::jsonb
           AND NOT EXISTS (SELECT 1 FROM public.deep_submissions toggle
                           WHERE toggle.message_id=m.id AND toggle.state='toggle')
         ORDER BY m.journal_position DESC LIMIT 24 FOR SHARE OF m",
    ).bind(&target.room).bind(target.connection).bind(target.service).bind(target.requester)
        .bind(&target.human_id).bind(&target.recipient_id).bind(position).fetch_all(&mut **tx).await?;
    let history_ids = history.iter().map(|row| row.try_get::<&str, _>("id")).collect::<Result<Vec<_>, _>>()?;
    for row in &inputs {
        if !history_ids.contains(&row.try_get::<&str, _>("id")?) { return Ok(None); }
    }
    let language: &str = config.try_get("language")?;
    let name = format!("{} {}", config.try_get::<&str, _>("first_name")?, config.try_get::<&str, _>("last_name")?);
    let task_policy = if config.try_get::<bool, _>("response_only")? {
        "The user chose Reply now. Answer directly without repeating work."
    } else {
        "This normal turn cannot initiate new background work or amend a Task. Give the answer you can provide now."
    };
    let tools = if read {
        "Only the one declared read is available. You cannot change resources, enqueue work, or claim to have done so."
    } else {
        "You cannot invoke tools, change resources, enqueue work, or claim to have done so."
    };
    let instructions = format!(
        "You are {name}, the agent in this direct Chat. Reply in the conversation language ({language}) unless asked otherwise. \
         {task_policy} {tools} \
         Continue the conversation naturally.\nPosition: {}\nPersonality: {}\nJob description: {}",
        config.try_get::<Option<&str>, _>("job_title")?.unwrap_or_default(),
        config.try_get::<Option<&str>, _>("personality")?.unwrap_or_default(),
        config.try_get::<Option<&str>, _>("job_description")?.unwrap_or_default(),
    );
    let mut framed = vec![json!({"role":"system","content":instructions})];
    let mut bytes = instructions.len();
    let mut image: Option<(usize, String)> = None;
    for row in history.iter().rev() {
        if row.try_get::<Option<bool>, _>("actor")? != Some(true) || !row.try_get::<bool, _>("plain")? { return Ok(None); }
        let direction: &str = row.try_get("direction")?;
        if let Some(resources) = row.try_get::<Option<Value>, _>("resources")? {
            let Some(references) = resources.as_array() else { return Ok(None); };
            if !references.is_empty() {
                let Some(uri) = references.first().and_then(Value::as_str) else { return Ok(None); };
                if direction != "inbound" || references.len() != 1 || attachment::document_png_uri(uri).is_none()
                    || image.as_ref().is_some_and(|(_, original)| original != uri)
                {
                    return Ok(None);
                }
                // Repeated references are materialized only at their newest
                // occurrence, as in the managed hybrid transcript manifest.
                image = Some((framed.len(), uri.to_owned()));
            }
        }
        bytes += row.try_get::<i32, _>("bytes")? as usize;
        if bytes > MAX_TRANSCRIPT_BYTES { return Ok(None); }
        framed.push(json!({
            "role":if direction == "inbound" {"user"} else {"assistant"},
            "content":row.try_get::<&str, _>("text")?,
        }));
    }
    Ok(Some(Context { target, profile: config.try_get("profile_id")?, topic: config.try_get("topic")?,
        anchor, prompt, instructions,
        history: Value::Array(framed), image }))
}

async fn image_source(
    tx: &mut Tx<'_>, context: &Context, role: Option<i32>, resolver: Option<&dyn attachment::Resolver>,
) -> Result<Option<(wire::ImageManifest, attachment::Source)>, Error> {
    let (Some((history_index, uri)), Some(role), Some(resolver)) = (&context.image, role, resolver) else {
        return Ok(None);
    };
    let Some((document, attachment)) = attachment::document_png_uri(uri) else { return Ok(None); };
    let access = attachment::Access {
        requester: context.target.requester, role, agent: context.target.agent, document, attachment,
    };
    Ok(resolver.resolve(tx, access).await?.map(|source| (wire::ImageManifest {
        history_index: *history_index, uri: uri.clone(), sha256: source.sha256.clone(),
    }, source)))
}

async fn has_calls(tx: &mut Tx<'_>, id: &str) -> Result<bool, Error> {
    query_scalar("SELECT EXISTS(SELECT FROM public.llm_calls WHERE conversation_round_id=$1::text::uuid OR id=$1::text::uuid)")
        .bind(id).fetch_one(&mut **tx).await
}

/// Used by the explicit standalone Respond command before promising execution.
/// The caller checks the command's status, role, and expected attempt version.
pub async fn supports_response_only(tx: &mut Tx<'_>, id: &str) -> Result<bool, Error> {
    let Some((room, requester)) = identity(tx, id).await? else { return Ok(false); };
    let Some(target) = target(tx, requester, &room).await? else { return Ok(false); };
    let Some(context) = context(tx, id, target).await? else { return Ok(false); };
    Ok(context.image.is_none() && !has_calls(tx, id).await? && wire::model(tx, context.profile, false).await?.is_some())
}

pub enum NormalAdmission { Admitted, Unsupported, Busy }

/// The caller stages a canonical journal row, link and admission in its
/// transaction. A false result rolls that transaction back, including the round.
pub async fn admit_normal_text(tx: &mut Tx<'_>, id: &str, input: &str) -> Result<NormalAdmission, Error> {
    admit_normal_with_attachments(tx, id, input, None, None).await
}

pub async fn admit_normal_with_attachments(
    tx: &mut Tx<'_>, id: &str, input: &str, role: Option<i32>, resolver: Option<&dyn attachment::Resolver>,
) -> Result<NormalAdmission, Error> {
    let Some((room, requester)) = identity(tx, id).await? else { return Ok(NormalAdmission::Unsupported); };
    let Some(target) = target(tx, requester, &room).await? else { return Ok(NormalAdmission::Unsupported); };
    if query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT FROM public.conversation_rounds WHERE room_id=$1::text::uuid
                        AND status IN ('CLAIMED','RUNNING'))",
    ).bind(&room).fetch_one(&mut **tx).await? {
        return Ok(NormalAdmission::Busy);
    }
    let Some(mut ctx) = context(tx, id, target).await? else { return Ok(NormalAdmission::Unsupported); };
    let Some(original) = normal::persisted(tx, id, Some(input)).await? else { return Ok(NormalAdmission::Unsupported); };
    let media = if ctx.image.is_some() {
        let (Some((image, _)), Some(role_id)) = (image_source(tx, &ctx, role, resolver).await?, role) else {
            return Ok(NormalAdmission::Unsupported);
        };
        Some(normal::MediaBinding { role_id, uri:image.uri, sha256:image.sha256 })
    } else { None };
    let binding = match normal::prove(tx, &ctx, media.as_ref(), role).await? {
        normal::Proof::Qualified(binding) => binding,
        normal::Proof::Busy => return Ok(NormalAdmission::Busy),
        normal::Proof::Unsupported => return Ok(NormalAdmission::Unsupported),
    };
    if original.is_some_and(|original| original != binding) || has_calls(tx, id).await? {
        return Ok(NormalAdmission::Unsupported);
    }
    if !decorate_bounded(tx, &mut ctx).await? { return Ok(NormalAdmission::Unsupported); }
    if normal::persist(tx, id, input, &binding).await? { Ok(NormalAdmission::Admitted) }
    else { Ok(NormalAdmission::Unsupported) }
}

async fn decorate_bounded(tx: &mut Tx<'_>, context: &mut Context) -> Result<bool, Error> {
    normal::decorate_prompt(tx, context).await?;
    Ok(serde_json::to_vec(&context.history).is_ok_and(|value| value.len() <= MAX_TRANSCRIPT_BYTES))
}

async fn terminal_if_marked(tx: &mut Tx<'_>, id: &str, room: &str) -> Result<(), Error> {
    // No provider permission is needed to close an already accepted round
    // whose authority changed. Never claim or send work in this branch.
    let locked = query_scalar::<_, bool>(
        "SELECT true FROM public.messenger_rooms WHERE id=$1::text::uuid FOR NO KEY UPDATE",
    ).bind(room).fetch_optional(&mut **tx).await?;
    if locked.is_none() { return Ok(()); }
    let marked = query_scalar::<_, bool>(
        "SELECT true FROM public.conversation_rounds r WHERE r.id=$1::text::uuid AND r.status='FROZEN'
           AND NOT r.response_only AND EXISTS (SELECT FROM public.conversation_round_messages l
                    JOIN public.messenger_messages m ON m.id=l.message_id WHERE l.round_id=r.id AND l.role='input'
                    AND m.metadata ? $2) FOR NO KEY UPDATE OF r",
    ).bind(id).bind(normal::MARKER).fetch_optional(&mut **tx).await?;
    if marked.is_some() { finish_error(tx, id, LOST_SCOPE).await?; }
    Ok(())
}

async fn claim(tx: &mut Tx<'_>, id: String) -> Result<Option<Claim>, Error> {
    let identity = query(
        "SELECT room_id::text, requester_user_id, response_only FROM public.conversation_rounds
         WHERE id=$1::text::uuid AND status='FROZEN'",
    ).bind(&id).fetch_optional(&mut **tx).await?;
    let Some(identity) = identity else { return Ok(None); };
    let room: String = identity.try_get("room_id")?;
    let response_only: bool = identity.try_get("response_only")?;
    let Some(requester) = identity.try_get("requester_user_id")? else {
        terminal_if_marked(tx, &id, &room).await?;
        return Ok(None);
    };
    let Some(target) = target(tx, requester, &room).await? else {
        terminal_if_marked(tx, &id, &room).await?;
        return Ok(None);
    };
    let agent = target.agent;
    let persisted = if response_only { None } else { normal::persisted(tx, &id, None).await?.flatten() };
    let has_read = persisted.as_ref().is_some_and(|binding| binding.read.is_some());
    let Some(context) = context_for(tx, &id, target, has_read).await? else {
        terminal_if_marked(tx, &id, &room).await?;
        return Ok(None);
    };
    if !query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT FROM public.conversation_rounds r WHERE r.id=$1::text::uuid AND r.status='FROZEN'
           AND r.response_only=$2 AND NOT EXISTS (SELECT 1 FROM public.conversation_rounds live
                        WHERE live.room_id=r.room_id AND live.status IN ('CLAIMED','RUNNING')))",
    ).bind(&id).bind(response_only).fetch_one(&mut **tx).await? { return Ok(None); }
    let normal = if response_only { None } else {
        let Some(expected) = persisted else {
            terminal_if_marked(tx, &id, &room).await?;
            return Ok(None);
        };
        match normal::prove(tx, &context, expected.media.as_ref(), expected.read.as_ref().map(|read| read.role_id)).await? {
            normal::Proof::Qualified(binding) if binding == expected => Some(expected),
            normal::Proof::Busy => return Ok(None),
            _ => {
                terminal_if_marked(tx, &id, &room).await?;
                return Ok(None);
            }
        }
    };
    if response_only && context.image.is_some() { return Ok(None); }
    if has_read {
        if wire::tool::has_foreign_calls(tx, &id).await? {
            terminal_if_marked(tx, &id, &room).await?;
            return Ok(None);
        }
    } else {
        match wire::receipt(tx, &id, agent, requester).await? {
            Receipt::Complete { .. } => {}
            Receipt::Absent if !has_calls(tx, &id).await? && wire::model(tx, context.profile, false).await?.is_some() => {}
            _ => {
                if normal.is_some() { terminal_if_marked(tx, &id, &room).await?; }
                return Ok(None);
            }
        }
    }
    let lease = scheduler::claim_frozen(tx, &id, OWNER, LEASE_SECONDS).await?;
    Ok(Some(Claim { id, lease, room, agent, requester, normal }))
}

async fn owned(tx: &mut Tx<'_>, claim: &Claim) -> Result<bool, Error> {
    query_scalar::<_, bool>(
        "SELECT lease_expires_at > clock_timestamp() FROM public.conversation_rounds
         WHERE id=$1::text::uuid AND room_id=$2::text::uuid AND requester_user_id=$3
           AND lease_owner=$4 AND lease_token=$5::text::uuid AND status IN ('CLAIMED','RUNNING')
         FOR NO KEY UPDATE",
    ).bind(&claim.id).bind(&claim.room).bind(claim.requester).bind(OWNER).bind(&claim.lease)
        .fetch_optional(&mut **tx).await.map(|row| row == Some(true))
}

async fn finish_error(tx: &mut Tx<'_>, id: &str, error: &str) -> Result<(), Error> {
    scheduler::close_attempt(tx, id, "ERROR", Some(error)).await?;
    scheduler::finish_round(tx, id, "ERROR_RESOLVED", scheduler::Finish {
        error: Some(error), delivery: Some("SKIPPED"), clear_control: true, ..Default::default()
    }).await?;
    scheduler::consume_inputs(tx, id).await
}

async fn apply_requested_control(tx: &mut Tx<'_>, claim: &Claim) -> Result<bool, Error> {
    let sql = format!("{} AND id=$1::text::uuid AND control_action IN ('pause','stop')", scheduler::RECOVERY_ROUND);
    let Some(row) = query(&sql).bind(&claim.id).fetch_optional(&mut **tx).await? else { return Ok(false); };
    scheduler::recover_round(tx, None, &row, false).await?;
    Ok(true)
}

async fn supersede_if_needed(tx: &mut Tx<'_>, claim: &Claim) -> Result<bool, Error> {
    if let Some(successor) = scheduler::pending_successor(tx, &claim.id, &claim.room).await? {
        scheduler::merge_inputs(tx, &claim.id, &successor).await?;
        scheduler::close_attempt(tx, &claim.id, "SUPERSEDED", None).await?;
        scheduler::finish_round(tx, &claim.id, "SUPERSEDED", scheduler::Finish {
            delivery: Some("SKIPPED"), clear_control: true, ..Default::default()
        }).await?;
        return Ok(true);
    }
    Ok(false)
}

/// The outbox path is never used. The existing journal link and terminal round
/// become visible in one transaction, after the physical receipt was committed.
async fn deliver(tx: &mut Tx<'_>, claim: &Claim, context: Context, receipt: Receipt) -> Result<(), Error> {
    deliver_with_read(tx, claim, context, receipt, None).await
}

async fn deliver_with_read(tx: &mut Tx<'_>, claim: &Claim, context: Context, receipt: Receipt, tool: Option<&str>) -> Result<(), Error> {
    if supersede_if_needed(tx, claim).await? { return Ok(()); }
    let Receipt::Complete { text, prompt, instructions, cost, usage, .. } = receipt else {
        return finish_error(tx, &claim.id, UNUSABLE).await;
    };
    stage_round_reply(tx, &context.target, &claim.id, &context.anchor, &text).await?;
    let Some(reply) = scheduler::link_committed_reply(tx, &claim.id, &claim.room).await? else {
        return Err(Error::Protocol("standalone Chat reply could not be linked".into()));
    };
    if !owned(tx, claim).await? {
        return Err(Error::Protocol("standalone Chat lease ended before local reply commit".into()));
    }
    query("UPDATE public.conversation_rounds SET execution_result=$2, first_text_at=clock_timestamp()
           WHERE id=$1::text::uuid")
        .bind(&claim.id).bind(json!({
            "schema_version":"galaris.execution-result/v1", "success":true, "result":text, "cost":cost, "usage":usage,
            "prompt":prompt, "system_prompt":instructions,
            "messages":[{"type":"text","content":text}], "tools_used":tool.into_iter().collect::<Vec<_>>(),
            "metadata":{"run_id":claim.id,"conversation_round_id":claim.id,"driver_code":"internal","agent_id":claim.agent},
        })).execute(&mut **tx).await?;
    scheduler::close_attempt(tx, &claim.id, "SUCCESS", None).await?;
    scheduler::finish_round(tx, &claim.id, "SUCCEEDED", scheduler::Finish {
        delivery: Some("DELIVERED"), clear_control: true, clear_checkpoint: true, ..Default::default()
    }).await?;
    scheduler::consume_inputs(tx, &claim.id).await?;
    crate::standalone_events::notify_message(tx, &claim.room, &claim.id, &reply, true).await
}

async fn deliver_authorized(
    tx: &mut Tx<'_>, claim: &Claim, context: Context, receipt: Receipt,
    resolver: Option<&dyn attachment::Resolver>,
) -> Result<(), Error> {
    if let Receipt::Complete { image, .. } = &receipt {
        let actual = bound_image_source(tx, claim, &context, resolver).await?.map(|(manifest, _)| manifest);
        if actual.as_ref() != image.as_ref() || context.image.is_some() != actual.is_some() {
            return finish_error(tx, &claim.id, LOST_SCOPE).await;
        }
    }
    deliver(tx, claim, context, receipt).await
}

async fn bound_image_source(
    tx: &mut Tx<'_>, claim: &Claim, context: &Context, resolver: Option<&dyn attachment::Resolver>,
) -> Result<Option<(wire::ImageManifest, attachment::Source)>, Error> {
    let Some(binding) = claim.normal.as_ref().and_then(|binding| binding.media.as_ref()) else { return Ok(None); };
    Ok(image_source(tx, context, Some(binding.role_id), resolver).await?
        .filter(|(manifest, _)| manifest.uri == binding.uri && manifest.sha256 == binding.sha256))
}

enum Prepared {
    Done,
    Saturated,
    Stage(wire::ImageManifest, attachment::Source),
    Submission(galaris_llm::standalone_responses::Submission),
}

async fn prepare(
    pool: &PgPool, settings: &Settings, encryption: &ParameterEncryption, claim: &Claim, can_wait: bool,
    resolver: Option<&dyn attachment::Resolver>, staged: Option<&wire::PreparedImage>,
) -> Result<Prepared, String> {
    let db = |error| settings.diagnostic(&error);
    let mut tx = pool.begin().await.map_err(db)?;
    let current = target(&mut tx, claim.requester, &claim.room).await.map_err(db)?;
    if !owned(&mut tx, claim).await.map_err(db)? { return Ok(Prepared::Done); }
    if apply_requested_control(&mut tx, claim).await.map_err(db)?
        || supersede_if_needed(&mut tx, claim).await.map_err(db)?
    {
        tx.commit().await.map_err(db)?;
        return Ok(Prepared::Done);
    }
    let context = match current.filter(|target| target.agent == claim.agent) {
        Some(target) => context(&mut tx, &claim.id, target).await.map_err(db)?,
        None => None,
    };
    let Some(mut context) = context else {
        finish_error(&mut tx, &claim.id, LOST_SCOPE).await.map_err(db)?;
        tx.commit().await.map_err(db)?;
        return Ok(Prepared::Done);
    };
    let receipt = wire::receipt(&mut tx, &claim.id, claim.agent, claim.requester).await.map_err(db)?;
    if !matches!(receipt, Receipt::Absent) || has_calls(&mut tx, &claim.id).await.map_err(db)? {
        deliver_authorized(&mut tx, claim, context, receipt, resolver).await.map_err(db)?;
        tx.commit().await.map_err(db)?;
        return Ok(Prepared::Done);
    }
    if let Some(expected) = &claim.normal {
        match normal::prove(&mut tx, &context, expected.media.as_ref(), None).await.map_err(db)? {
            normal::Proof::Qualified(current) if &current == expected => {}
            normal::Proof::Busy if can_wait => {
                tx.rollback().await.map_err(db)?;
                return Ok(Prepared::Saturated);
            }
            _ => {
                finish_error(&mut tx, &claim.id, LOST_SCOPE).await.map_err(db)?;
                tx.commit().await.map_err(db)?;
                return Ok(Prepared::Done);
            }
        }
        if !decorate_bounded(&mut tx, &mut context).await.map_err(db)? {
            finish_error(&mut tx, &claim.id, "The configured Conversation input exceeds its context bound.")
                .await.map_err(db)?;
            tx.commit().await.map_err(db)?;
            return Ok(Prepared::Done);
        }
    }
    let Some(model) = wire::model(&mut tx, context.profile, true).await.map_err(db)? else {
        finish_error(&mut tx, &claim.id, LOST_SCOPE).await.map_err(db)?;
        tx.commit().await.map_err(db)?;
        return Ok(Prepared::Done);
    };
    if claim.normal.as_ref().is_some_and(|binding| !binding.matches(&model)) {
        finish_error(&mut tx, &claim.id, LOST_SCOPE).await.map_err(db)?;
        tx.commit().await.map_err(db)?;
        return Ok(Prepared::Done);
    }
    if context.image.is_some() {
        let source = bound_image_source(&mut tx, claim, &context, resolver).await.map_err(db)?;
        match (source, staged) {
            (Some((manifest, source)), None) => {
                tx.rollback().await.map_err(db)?;
                return Ok(Prepared::Stage(manifest, source));
            }
            (Some((manifest, _)), Some(staged)) if manifest == staged.manifest => {}
            _ => {
                finish_error(&mut tx, &claim.id, LOST_SCOPE).await.map_err(db)?;
                tx.commit().await.map_err(db)?;
                return Ok(Prepared::Done);
            }
        }
    } else if staged.is_some() {
        finish_error(&mut tx, &claim.id, LOST_SCOPE).await.map_err(db)?;
        tx.commit().await.map_err(db)?;
        return Ok(Prepared::Done);
    }
    let Ok(key) = encryption.decrypt_credential(&model.encrypted_key) else {
        finish_error(&mut tx, &claim.id, "The configured Conversation credential is unavailable.").await.map_err(db)?;
        tx.commit().await.map_err(db)?;
        return Ok(Prepared::Done);
    };
    if query_scalar::<_, bool>(
        "UPDATE public.conversation_rounds SET status='RUNNING' WHERE id=$1::text::uuid
         AND response_only=$3 AND status='CLAIMED' AND lease_token=$2::text::uuid
         AND lease_expires_at>clock_timestamp() RETURNING true",
    ).bind(&claim.id).bind(&claim.lease).bind(claim.normal.is_none()).fetch_optional(&mut *tx).await.map_err(db)?.is_none() {
        return Ok(Prepared::Done);
    }
    let Some(attempt) = bind_plain_round(&mut tx, &claim.id, &claim.lease, model.id, &model.code).await.map_err(db)? else {
        return Ok(Prepared::Done);
    };
    let slot = wire::Slot { round:&claim.id, attempt:&attempt, agent:claim.agent };
    let submission = wire::reserve::<ConversationAuthorization>(
        &mut tx, slot, model, &key, context.history, &context.prompt, &context.instructions, staged,
    ).await.map_err(db)?;
    let submission = match submission {
        Ok(submission) => submission,
        Err(reason) if reason == "saturated" && can_wait => {
            // Capacity was declined before the physical slot existed. Undo
            // only the tentative model binding and keep this same round lease.
            tx.rollback().await.map_err(db)?;
            return Ok(Prepared::Saturated);
        }
        Err(_) => {
            finish_error(&mut tx, &claim.id, "The Conversation provider declined this request before submission.").await.map_err(db)?;
            tx.commit().await.map_err(db)?;
            return Ok(Prepared::Done);
        }
    };
    // If the commit ACK is lost the request cannot be posted. An expired
    // committed reservation is reconciled as ambiguous, never readmitted.
    tx.commit().await.map_err(db)?;
    Ok(Prepared::Submission(submission))
}

async fn run_claim(
    pool: &PgPool, settings: &Settings, encryption: &ParameterEncryption, claim: Claim,
    resolver: Option<&dyn attachment::Resolver>,
) -> Result<(), String> {
    if claim.normal.as_ref().is_some_and(|binding| binding.read.is_some()) {
        return mcp::run(pool, settings, encryption, &claim).await;
    }
    let db = |error| settings.diagnostic(&error);
    let wait_until = time::Instant::now() + CAPACITY_WAIT;
    let mut staged = None;
    let submission = loop {
        match prepare(pool, settings, encryption, &claim, time::Instant::now() < wait_until, resolver, staged.as_ref()).await? {
            Prepared::Done => return Ok(()),
            Prepared::Saturated => time::sleep(POLL).await,
            Prepared::Stage(manifest, source) => {
                let Some(bytes) = tokio::task::spawn_blocking(source.read).await.ok().flatten() else {
                    let mut tx = pool.begin().await.map_err(db)?;
                    if query_scalar::<_, bool>(
                        "SELECT true FROM public.messenger_rooms WHERE id=$1::text::uuid FOR NO KEY UPDATE",
                    ).bind(&claim.room).fetch_optional(&mut *tx).await.map_err(db)?.is_some()
                        && owned(&mut tx, &claim).await.map_err(db)?
                        && !apply_requested_control(&mut tx, &claim).await.map_err(db)?
                    {
                        finish_error(&mut tx, &claim.id, "The Conversation image is unavailable.").await.map_err(db)?;
                    }
                    return tx.commit().await.map_err(db);
                };
                staged = Some(wire::PreparedImage { manifest, bytes });
            }
            Prepared::Submission(submission) => break submission,
        }
    };
    drop(staged);
    let mut transport = std::pin::pin!(submission.send());
    let mut heartbeat = time::interval_at(time::Instant::now() + Duration::from_secs(5), Duration::from_secs(5));
    let result = loop {
        tokio::select! {
            completed = &mut transport => break completed,
            _ = heartbeat.tick() => {
                let mut tx = pool.begin().await.map_err(db)?;
                let state = scheduler::renew_round(&mut tx, &claim.id, &claim.lease, LEASE_SECONDS).await.map_err(db)?;
                tx.commit().await.map_err(db)?;
                if state["state"] != "running" { return Ok(()); }
            }
        }
    };
    let mut tx = pool.begin().await.map_err(db)?;
    wire::record(&mut tx, settings, &claim.id, result).await?;
    tx.commit().await.map_err(db)?;
    let mut tx = pool.begin().await.map_err(db)?;
    let current = target(&mut tx, claim.requester, &claim.room).await.map_err(db)?;
    if !owned(&mut tx, &claim).await.map_err(db)? { return Ok(()); }
    if apply_requested_control(&mut tx, &claim).await.map_err(db)? { return tx.commit().await.map_err(db); }
    let context = match current.filter(|target| target.agent == claim.agent) {
        Some(target) => context(&mut tx, &claim.id, target).await.map_err(db)?,
        None => None,
    };
    if let Some(context) = context {
        let receipt = wire::receipt(&mut tx, &claim.id, claim.agent, claim.requester).await.map_err(db)?;
        deliver_authorized(&mut tx, &claim, context, receipt, resolver).await.map_err(db)?;
    } else {
        finish_error(&mut tx, &claim.id, LOST_SCOPE).await.map_err(db)?;
    }
    tx.commit().await.map_err(db)
}

async fn recover(pool: &PgPool, settings: &Settings, encryption: &ParameterEncryption) -> Result<(), String> {
    let db = |error| settings.diagnostic(&error);
    let mut tx = pool.begin().await.map_err(db)?;
    let sql = format!("{} AND lease_owner=$1 AND lease_expires_at<=clock_timestamp()
                        ORDER BY lease_expires_at,id LIMIT 1 FOR NO KEY UPDATE SKIP LOCKED", scheduler::RECOVERY_ROUND);
    let row = query(&sql).bind(OWNER).fetch_optional(&mut *tx).await.map_err(db)?;
    let Some(row) = row else { return Ok(()); };
    let id: &str = row.try_get("id").map_err(db)?;
    let attribution = query(
        "SELECT r.requester_user_id,c.agent_id FROM public.conversation_rounds r
         JOIN public.messenger_rooms m ON m.id=r.room_id JOIN public.connections c ON c.id=m.connection_id
         WHERE r.id=$1::text::uuid",
    ).bind(id).fetch_one(&mut *tx).await.map_err(db)?;
    let agent = attribution.try_get("agent_id").map_err(db)?;
    let requester = attribution.try_get::<Option<i32>, _>("requester_user_id").map_err(db)?;
    if let Some(expected) = normal::persisted(&mut tx, id, None).await.map_err(db)?.flatten()
        && expected.read.is_some()
    {
        let room: &str = row.try_get("room").map_err(db)?;
        if matches!(row.try_get::<Option<&str>, _>("control_action").map_err(db)?, Some("pause" | "stop")) {
            scheduler::recover_round(&mut tx, None, &row, true).await.map_err(db)?;
        } else {
            mcp::recover(&mut tx, settings, encryption, id, room, agent, requester, &expected).await?;
        }
        return tx.commit().await.map_err(db);
    }
    let receipt = if let Some(requester) = requester {
        wire::receipt(&mut tx, id, agent, requester).await.map_err(db)?
    } else { Receipt::Unusable };
    match receipt {
        Receipt::Running => {
            wire::reconcile_abandoned(&mut tx, settings, id, agent, requester.expect("a scoped receipt")).await?;
            finish_error(&mut tx, id, UNUSABLE).await.map_err(db)?;
        }
        Receipt::Unusable => finish_error(&mut tx, id, UNUSABLE).await.map_err(db)?,
        Receipt::Absent | Receipt::Complete { .. } => {
            if row.try_get::<bool, _>("has_checkpoint").map_err(db)? || row.try_get::<bool, _>("effect_started").map_err(db)? {
                finish_error(&mut tx, id, UNUSABLE).await.map_err(db)?;
            } else {
                scheduler::recover_round(&mut tx, None, &row, true).await.map_err(db)?;
            }
        }
    }
    tx.commit().await.map_err(db)
}

pub async fn run_loop(pool: PgPool, settings: Settings, stop: watch::Receiver<bool>) -> Result<(), String> {
    run_loop_inner(pool, settings, stop, None).await
}

pub async fn run_loop_with_attachments(
    pool: PgPool, settings: Settings, stop: watch::Receiver<bool>, resolver: &dyn attachment::Resolver,
) -> Result<(), String> {
    run_loop_inner(pool, settings, stop, Some(resolver)).await
}

async fn run_loop_inner(
    pool: PgPool, settings: Settings, mut stop: watch::Receiver<bool>, resolver: Option<&dyn attachment::Resolver>,
) -> Result<(), String> {
    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .map_err(|_| "ENCRYPTION_MASTER_KEY is required for autonomous Conversation".to_owned())?;
    if std::env::var("APP_ENV").as_deref() != Ok("dev") && master.trim().chars().count() < 32 {
        return Err("ENCRYPTION_MASTER_KEY does not meet the native execution requirements".into());
    }
    let encryption = ParameterEncryption::new(&master).map_err(|_| "Invalid autonomous Conversation master key")?;
    let db = |error| settings.diagnostic(&error);
    let mut cursor: Option<String> = None;
    let mut backoff = POLL;
    while !*stop.borrow() {
        let scan = async {
            recover(&pool, &settings, &encryption).await?;
            query_scalar::<_, String>(
            "SELECT r.id::text FROM public.conversation_rounds r
             WHERE r.status='FROZEN' AND r.driver_code='internal' AND r.voice_session_id IS NULL
               AND (r.response_only OR EXISTS(SELECT 1 FROM public.conversation_round_messages l
                    JOIN public.messenger_messages m ON m.id=l.message_id WHERE l.round_id=r.id AND l.role='input'
                    AND m.metadata ? $2))
               AND ($1::text IS NULL OR r.id>$1::text::uuid) ORDER BY r.id LIMIT 16",
            ).bind(cursor.as_deref()).bind(normal::MARKER).fetch_all(&pool).await.map_err(db)
        }.await;
        let ids = match scan {
            Ok(ids) => { backoff = POLL; ids }
            Err(error) => {
                eprintln!("Standalone Conversation scan failed: {error}");
                tokio::select! {
                    changed = stop.changed() => if changed.is_err() { return Ok(()); },
                    () = time::sleep(backoff) => {},
                };
                backoff = (backoff * 2).min(Duration::from_secs(8));
                continue;
            }
        };
        let more = ids.len() == 16;
        for id in ids {
            if *stop.borrow() { return Ok(()); }
            cursor = Some(id.clone());
            let result = async {
                let mut tx = pool.begin().await.map_err(db)?;
                let outcome = claim(&mut tx, id).await.map_err(db)?;
                tx.commit().await.map_err(db)?;
                if let Some(claim) = outcome {
                    run_claim(&pool, &settings, &encryption, claim, resolver).await?;
                }
                Ok::<_, String>(())
            }.await;
            if let Err(error) = result {
                // Durable attempts and permits, not the failed stack, decide
                // whether the eventual expiry is safe to resume.
                eprintln!("Standalone Conversation execution failed: {error}");
            }
        }
        if !more { cursor = None; }
        tokio::select! {
            changed = stop.changed() => if changed.is_err() { return Ok(()); },
            () = time::sleep(POLL) => {},
        }
    }
    Ok(())
}
