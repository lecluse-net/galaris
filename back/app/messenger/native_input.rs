//! Canonical journal operations for a human posting native Chat text.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{FromRow, Postgres, Transaction};
use uuid::Uuid;

use super::{catalogue, clarification, native_reply::lock_text_room};
use crate::app::inference::contracts::{InferenceError, PromptMessage, PromptRole};

type Tx<'a> = Transaction<'a, Postgres>;

pub(crate) mod context;
mod recovery;
pub(crate) use recovery::reconcile_internal_admissions;

#[derive(FromRow)]
pub(crate) struct Target {
    pub room_id: Uuid,
    pub agent_id: i32,
    pub requester: i32,
    pub topic_id: Option<Uuid>,
    pub(crate) connection_id: i32,
    pub(super) service_id: i32,
    pub(super) locator: String,
    pub(super) sender_id: Uuid,
    sender_external: String,
    sender_name: String,
    sender_role: String,
    sender_joined: DateTime<Utc>,
    sender_muted: bool,
    pub(super) agent_identity: Uuid,
    agent_external: String,
    agent_name: String,
}

impl Target {
    pub(crate) fn speakers(&self) -> (&str, &str) {
        (&self.sender_name, &self.agent_name)
    }

    pub(crate) fn file_uri(&self, id: Uuid) -> String {
        format!("chat://{}/{id}", self.locator)
    }
}

pub(crate) async fn channel_enabled(db: &mut Tx<'_>) -> Result<bool, sqlx::Error> {
    let configured = catalogue::lock_channels(db).await?;
    Ok(catalogue::enabled(configured.as_deref()).contains(&"internal"))
}

pub(super) fn attachment_limit(raw: Option<&str>) -> u64 {
    raw.and_then(|value| value.parse::<u64>().ok())
        .filter(|value| (1..=1000).contains(value))
        .unwrap_or(1000)
        * 1_000_000
}

/// The status endpoint needs both values from its authorized Chat snapshot.
pub(crate) async fn chat_settings(db: &mut Tx<'_>) -> Result<(bool, u64), sqlx::Error> {
    const LIMIT: &str = "MESSENGER_CONTENT_MAX_MB";
    let settings = crate::core::params::lock_stored_values(db, &[catalogue::CHANNELS, LIMIT]).await?;
    let channels = settings.get(catalogue::CHANNELS).and_then(Option::as_deref);
    Ok((
        catalogue::enabled(channels).contains(&"internal"),
        attachment_limit(settings.get(LIMIT).and_then(Option::as_deref)),
    ))
}

pub(crate) async fn lock_target(
    db: &mut Tx<'_>,
    room: Uuid,
    user: i32,
) -> Result<Option<Target>, InferenceError> {
    if !lock_text_room(db, room).await? {
        return Ok(None);
    }
    text_target(db, room, user).await
}

/// Rebuild the target used by the authorized post. The one-message override
/// is part of that admission, unlike a later classification or audit edit.
pub(crate) async fn lock_work_target(
    db: &mut Tx<'_>,
    room: Uuid,
    user: i32,
    message: Uuid,
) -> Result<Option<Target>, InferenceError> {
    let Some(mut target) = lock_target(db, room, user).await? else {
        return Ok(None);
    };
    if let Some(topic) = sqlx::query_scalar::<_, Uuid>(
        "SELECT topic_id FROM public.messenger_messages
         WHERE id=$1 AND messenger_room_id=$2 AND requester_user_id=$3 AND connection_id=$4
           AND direction='inbound' AND status='admitted' AND deleted_at IS NULL
           AND topic_overridden AND metadata->'chat_requested_topic'=to_jsonb(topic_id)
         FOR SHARE",
    )
    .bind(message)
    .bind(room)
    .bind(user)
    .bind(target.connection_id)
    .fetch_optional(&mut **db)
    .await
    .map_err(|_| InferenceError::Storage)?
    {
        target.topic_id = Some(topic);
    }
    Ok(Some(target))
}

/// Only an authenticated post may complete a historical internal owner link.
/// The caller commits it with the message after checking all current grants.
pub(crate) async fn lock_post_target(
    db: &mut Tx<'_>,
    room: Uuid,
    user: i32,
) -> Result<Option<Target>, InferenceError> {
    if !lock_text_room(db, room).await? {
        return Ok(None);
    }
    if let Some(target) = text_target(db, room, user).await? {
        return Ok(Some(target));
    }
    sqlx::query(
        "UPDATE public.messenger_users i SET galaris_user_id=$2
         FROM public.messenger_rooms r
         JOIN public.connections c ON c.id=r.connection_id AND c.active
         JOIN public.services s ON s.id=c.service_id AND s.code='chat'
         JOIN public.messenger_room_users h ON h.room_id=r.id AND h.role='owner'
         WHERE r.id=$1 AND h.user_id=i.id AND i.service_id=s.id
           AND i.external_id='user:' || $2::integer::text AND i.galaris_user_id IS NULL
           AND NOT i.is_ai AND i.agent_id IS NULL AND i.deleted_at IS NULL AND i.deleted_by IS NULL
           AND NOT EXISTS (SELECT FROM public.messenger_users other
                           WHERE other.service_id=s.id AND other.galaris_user_id=$2)",
    )
    .bind(room)
    .bind(user)
    .execute(&mut **db)
    .await
    .map_err(|_| InferenceError::Storage)?;
    // Another room may have completed the same link while this update waited.
    text_target(db, room, user).await
}

/// A private draft can still be recovered when the room cannot send.
pub(crate) async fn lock_draft_target(
    db: &mut Tx<'_>,
    room: Uuid,
    user: i32,
) -> Result<Option<Target>, InferenceError> {
    let locked = sqlx::query_scalar::<_, bool>(
        "SELECT true FROM public.messenger_rooms r
         JOIN public.connections c ON c.id = r.connection_id
         JOIN public.services s ON s.id = c.service_id AND s.code = 'chat'
         WHERE r.id = $1 AND r.kind = 'direct' AND r.conversation_type = 'text' AND r.deleted_at IS NULL
         FOR NO KEY UPDATE OF r",
    ).bind(room).fetch_optional(&mut **db).await.map_err(|_| InferenceError::Storage)?;
    if locked.is_none() {
        return Ok(None);
    }
    lock_membership(db, room, user, false).await.map_err(|_| InferenceError::Storage)
}

async fn lock_membership(
    db: &mut Tx<'_>,
    room: Uuid,
    user: i32,
    require_active: bool,
) -> Result<Option<Target>, sqlx::Error> {
    sqlx::query_as::<_, Target>(concat!(
        "SELECT r.id AS room_id, c.id AS connection_id, c.agent_id, s.id AS service_id,
                r.external_id AS locator, r.topic_id, human.galaris_user_id AS requester,
                human.id AS sender_id, human.external_id AS sender_external, human.display_name AS sender_name,
                h.role AS sender_role, h.joined_at AS sender_joined, h.muted AS sender_muted,
                agent.id AS agent_identity, agent.external_id AS agent_external, agent.display_name AS agent_name ",
        include_str!("native_input/membership.sql"),
        " FOR SHARE OF c, s, h, human, agent, a"
    ))
    .bind(&[room][..])
    .bind(user)
    .bind(require_active)
    .fetch_optional(&mut **db)
    .await
}

/// The tool has locked all candidate rooms in ID order. Apply the same
/// direct audience as a single text target, returning only qualifying IDs.
pub(super) async fn personal_text_rooms(
    db: &mut Tx<'_>,
    rooms: &[Uuid],
    user: i32,
    connection: i32,
    agent: i32,
) -> Result<std::collections::HashSet<Uuid>, InferenceError> {
    if rooms.is_empty() {
        return Ok(Default::default());
    }
    let ids = sqlx::query_scalar::<_, Uuid>(concat!(
        "SELECT r.id ",
        include_str!("native_input/membership.sql"),
        " AND c.id=$4 AND c.agent_id=$5
          ORDER BY r.id FOR SHARE OF c, s, h, human, agent, a"
    ))
    .bind(rooms)
    .bind(user)
    .bind(true)
    .bind(connection)
    .bind(agent)
    .fetch_all(&mut **db)
    .await
    .map_err(|_| InferenceError::Storage)?;
    Ok(ids.into_iter().collect())
}

/// Check whether the native composer could send a direct message in this room.
pub(crate) async fn text_target(
    db: &mut Tx<'_>,
    room: Uuid,
    user: i32,
) -> Result<Option<Target>, InferenceError> {
    text_target_for_snapshot(db, room, user).await.map_err(|_| InferenceError::Storage)
}

/// Keep the PostgreSQL error so a repeatable read can retry authorization.
pub(crate) async fn text_target_for_snapshot(
    db: &mut Tx<'_>,
    room: Uuid,
    user: i32,
) -> Result<Option<Target>, sqlx::Error> {
    lock_membership(db, room, user, true).await
}

pub(crate) async fn target_enabled(db: &mut Tx<'_>, target: &Target) -> Result<bool, sqlx::Error> {
    connection_channel_enabled(db, target.service_id, target.connection_id).await
}

pub(crate) async fn connection_channel_enabled(
    db: &mut Tx<'_>,
    service_id: i32,
    connection_id: i32,
) -> Result<bool, sqlx::Error> {
    Ok(!enabled_connections(db, &[(service_id, connection_id)]).await?.is_empty())
}

/// Keep the local overrides locked through the caller's commit. The caller
/// has already selected the live service and connection, in that lock order.
pub(crate) async fn enabled_connections(
    db: &mut Tx<'_>,
    accounts: &[(i32, i32)],
) -> Result<Vec<(i32, i32)>, sqlx::Error> {
    if accounts.is_empty() {
        return Ok(Vec::new());
    }
    let (services, connections): (Vec<_>, Vec<_>) = accounts.iter().copied().unzip();
    sqlx::query_as(concat!(
        "SELECT s.id, c.id
         FROM unnest($1::integer[], $2::integer[]) AS requested(service, connection)
         JOIN public.services s ON s.id=requested.service
         JOIN public.connections c ON c.service_id=s.id AND c.id=requested.connection ",
        include_str!("channel_setting.sql"),
        " WHERE ",
        include_str!("channel_enabled.sql")
    ))
    .bind(services)
    .bind(connections)
    .fetch_all(&mut **db)
    .await
}

/// The caller has locked the direct owner. Require the exact single AI
/// participant and its effective channel policy in this transaction.
pub(crate) async fn voice_channel(
    db: &mut Tx<'_>,
    room: Uuid,
) -> Result<Option<(i32, String)>, sqlx::Error> {
    sqlx::query_as(concat!(
        "SELECT c.id,r.external_id FROM public.messenger_rooms r
         JOIN public.connections c ON c.id=r.connection_id AND c.active
         JOIN public.services s ON s.id=c.service_id ",
        include_str!("channel_setting.sql"),
        " WHERE r.id=$1 AND c.agent_id=(
           SELECT min(u.agent_id) FROM public.messenger_room_users m
           JOIN public.messenger_users u ON u.id=m.user_id AND u.is_ai AND u.deleted_at IS NULL
           WHERE m.room_id=r.id HAVING count(*)=1
         ) AND ",
        include_str!("channel_enabled.sql")
    ))
    .bind(room)
    .fetch_optional(&mut **db)
    .await
}

pub(crate) enum PendingInteraction {
    Reply(super::questions::Candidate,Option<String>),
    Goal(Uuid),
    Choice(Uuid),
    Process { file_request: Option<Uuid> },
    Clarification(clarification::Pending),
    Unresolved,
}

#[derive(FromRow)]
struct Waiting {
    process: bool,
    file_request: Option<Uuid>,
    goal: Option<Uuid>,
    choice: Option<Uuid>,
    // Only populated when every pending interaction is a Work question.
    clarifications: Option<i64>,
}

async fn waiting_interactions(
    db: &mut Tx<'_>,
    target: &Target,
) -> Result<Option<Waiting>, sqlx::Error> {
    sqlx::query_as::<_, Waiting>(
        r#"SELECT bool_and(COALESCE(kind='process_human_activity' AND free_text AND user_id=$6
                  AND metadata->'interpretation_required'='true'::jsonb
                  AND metadata->'assigned_user_id'=to_jsonb($7::integer), false)) AS process,
                 CASE WHEN count(*)=1 AND bool_and(metadata @> '{"native_human":true,"outputs":[{"type":"File"}]}'::jsonb)
                     THEN min(id::text)::uuid END AS file_request,
                 CASE WHEN count(*)=1 AND bool_and(kind='goal_referrer_question' AND free_text AND metadata ? 'native_referrer')
                     THEN min(id::text)::uuid END AS goal,
                 CASE WHEN count(*)=1 AND bool_and(kind='tool_action_authorization' AND NOT free_text AND user_id=$6 AND metadata->'native_decision'='true'::jsonb)
                     THEN min(id::text)::uuid END AS choice,
                 CASE WHEN bool_and(COALESCE(kind='planner_clarification' AND free_text AND user_id=$6, false))
                     THEN count(*) END AS clarifications
         FROM public.messenger_interactions i
          WHERE connection_id = $1 AND service_id = $2 AND agent_id = $3 AND room_id IN ($4, $5)
            AND (user_id IS NULL OR user_id = $6) AND status = 'PENDING' AND kind <> 'question'
            AND (expires_at IS NULL OR expires_at > clock_timestamp())
            -- A button-only approval shares the conversation but never owns
            -- its next ordinary message. Only explicitly text-bound prompts do.
            AND NOT (kind='tool_action_authorization' AND NOT free_text
                AND i.metadata ? 'authorization_request_id'
                AND i.metadata->'native_decision' IS DISTINCT FROM 'true'::jsonb)
            AND (i.metadata->'native_decision' IS DISTINCT FROM 'true'::jsonb OR EXISTS (
              SELECT FROM public.service_action_authorizations a WHERE a.interaction_id=i.id AND a.status='pending'
                AND a.agent_id=$3 AND a.approver_user_id=$7 AND (a.expires_at IS NULL OR a.expires_at>clock_timestamp())))
          HAVING count(*) > 0"#,
    )
    .bind(target.connection_id)
    .bind(target.service_id)
    .bind(target.agent_id)
    .bind(target.room_id.to_string())
    .bind(&target.locator)
    .bind(&target.sender_external)
    .bind(target.requester)
    .fetch_optional(&mut **db)
    .await
}

/// Resolve the addressee before appending the message. An explicit reply to
/// a closed question must not become an ordinary turn or another decision.
pub(crate) async fn interaction_for_text(
    db: &mut Tx<'_>,
    target: &Target,
    reply: Option<&Anchor>,
    text: &str,
    separate_request: bool,
) -> Result<Option<PendingInteraction>, sqlx::Error> {
    let explicit = reply.is_some_and(|message| message.clarification);
    if explicit
        || (reply.is_none() && !separate_request && text.contains('#')
            && clarification::addressed(db, target, text).await?)
    {
        return clarification::resolve_reply(db, target, reply.map(Anchor::id), text, false).await;
    }
    let Some(waiting) = waiting_interactions(db, target).await? else {
        return Ok(None);
    };
    if let Some(id) = waiting.choice {
        return Ok(Some(PendingInteraction::Choice(id)));
    }
    if let Some(id) = waiting.goal {
        return Ok(Some(PendingInteraction::Goal(id)));
    }
    if waiting.process {
        return Ok(Some(PendingInteraction::Process { file_request: waiting.file_request }));
    }
    if separate_request || reply.is_some() {
        return Ok(waiting.clarifications.is_none().then_some(PendingInteraction::Unresolved));
    }
    clarification::resolve_reply(db, target, None, text, waiting.clarifications == Some(1)).await
}

#[derive(FromRow)]
pub(crate) struct Anchor {
    pub(crate) clarification: bool,
    pub(super) question: bool,
    id: Uuid,
    remote_message_id: String,
    text: String,
    direction: String,
}

impl Anchor {
    pub(crate) fn id(&self) -> Uuid {
        self.id
    }

    pub(crate) fn remote_id(&self) -> &str {
        &self.remote_message_id
    }

    pub(crate) fn prompt_context(&self) -> Value {
        json!({"role": if self.direction == "inbound" { "user" } else { "assistant" }, "text": self.text})
    }
}

pub(crate) async fn resolve_reply(
    db: &mut Tx<'_>,
    target: &Target,
    reply: Uuid,
) -> Result<Option<Anchor>, sqlx::Error> {
    reply_anchor(db, target, Some(reply)).await
}

/// With no explicit reply, consider only the last visible message in this dialogue.
/// Resolve it under the room lock, before inserting the new message.
pub(super) async fn reply_anchor(
    db: &mut Tx<'_>,
    target: &Target,
    reply: Option<Uuid>,
) -> Result<Option<Anchor>, sqlx::Error> {
    sqlx::query_as::<_, Anchor>(
        "SELECT id, remote_message_id, CASE WHEN $1::uuid IS NULL THEN '' ELSE text END AS text,
                direction, metadata ? 'native_clarification' AS clarification,
                metadata ? 'native_question' AS question
         FROM public.messenger_messages
         WHERE ($1::uuid IS NULL OR id = $1) AND messenger_room_id = $2 AND connection_id = $3 AND service_id = $4
           AND platform = 'internal' AND deleted_at IS NULL
           AND metadata->'conversation_output_pending' IS DISTINCT FROM 'true'::jsonb
           AND ((direction = 'inbound' AND status = 'admitted' AND sender_messenger_user_id = $5)
             OR (direction = 'outbound' AND status IN ('accepted', 'sent') AND sender_messenger_user_id = $6))
         ORDER BY journal_position DESC LIMIT 1 FOR SHARE",
    ).bind(reply).bind(target.room_id).bind(target.connection_id).bind(target.service_id)
     .bind(target.sender_id).bind(target.agent_identity).fetch_optional(&mut **db).await
}

pub(crate) struct TextInput<'a> {
    pub client_id: Uuid,
    pub text: &'a str,
    pub format: Option<&'a str>,
    pub expected_deep: Option<bool>,
    pub reply: Option<&'a str>,
    pub language: &'a str,
    pub resource_uris: &'a [String],
    pub displayed_repository: Option<Uuid>,
    pub project_task_id: Option<i32>,
    pub context_hash: Option<&'a str>,
    pub context_service: Option<&'static str>,
}

const WORK_REQUESTED: &str = "work_requested";
const WORK_REASONING_EFFORT: &str = "work_reasoning_effort";

#[derive(Clone, Copy, Default)]
pub(crate) struct WorkInput<'a> {
    pub requested: bool,
    pub reasoning_effort_override: Option<&'a str>,
}

impl WorkInput<'_> {
    pub(crate) fn requested(self) -> bool {
        self.requested || self.reasoning_effort_override.is_some()
    }

    fn write_to(self, metadata: &mut Value) {
        if self.requested() {
            metadata[WORK_REQUESTED] = json!(true);
        }
        if let Some(effort) = self.reasoning_effort_override {
            metadata[WORK_REASONING_EFFORT] = json!(effort);
        }
    }

    fn matches(self, metadata: &Value) -> bool {
        let requested = metadata
            .get(WORK_REQUESTED)
            // Older Rust receipts predate the Work rename. Never prefer them
            // over the current value when both keys are present.
            .or_else(|| metadata.get("task_requested"))
            .unwrap_or(&Value::Null);
        let expected = if self.requested() {
            Value::Bool(true)
        } else {
            Value::Null
        };
        requested == &expected
            && metadata[WORK_REASONING_EFFORT] == json!(self.reasoning_effort_override)
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ImageBinding {
    pub file_id: Uuid,
    pub role_id: i32,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ConversationImage {
    pub message_id: Uuid,
    pub uri: String,
    pub binding: ImageBinding,
}

#[derive(FromRow)]
pub(crate) struct JournalEntry {
    pub id: Uuid,
    remote_message_id: String,
    messenger_room_id: Option<Uuid>,
    service_id: Option<i32>,
    platform: String,
    requester_user_id: Option<i32>,
    sender_messenger_user_id: Option<Uuid>,
    text: String,
    reply_to: Option<String>,
    status: String,
    created_at: DateTime<Utc>,
    topic_id: Option<Uuid>,
    topic_overridden: bool,
    metadata: Value,
    live: bool,
    attachment: Option<Value>,
}

impl JournalEntry {
    pub(crate) fn attachment_source(&self) -> Option<&Value> {
        self.metadata.get("rust_chat_file")
    }
    pub(crate) fn matches_topic(&self, topic: Option<Uuid>) -> bool {
        self.metadata["chat_requested_topic"] == json!(topic)
    }

    pub(crate) fn uploaded_uris(&self) -> Option<Vec<String>> {
        let count = self
            .attachment_source()
            .map_or(0, |source| source.as_array().map_or(1, Vec::len));
        let mut uris: Vec<String> =
            serde_json::from_value(self.metadata["resource_uris"].clone()).ok()?;
        if uris.len() < count {
            return None;
        }
        uris.truncate(count);
        Some(uris)
    }

    pub(crate) fn matches(
        &self,
        target: &Target,
        input: &TextInput<'_>,
        work: WorkInput<'_>,
    ) -> bool {
        self.live
            && self.messenger_room_id == Some(target.room_id)
            && self.service_id == Some(target.service_id)
            && self.platform == "internal"
            && self.requester_user_id == Some(target.requester)
            && self.sender_messenger_user_id == Some(target.sender_id)
            && self.status == "admitted"
            && self.text == input.text
            && self.reply_to.as_deref() == input.reply
            && self.metadata["chat_composer_text_format"].as_str() == input.format
            && self.metadata["chat_expected_deep"].as_bool() == input.expected_deep
            && self.metadata["rust_chat_displayed_repository"] == json!(input.displayed_repository)
            && self.metadata["chat_context_hash"].as_str() == input.context_hash
            && self.metadata["project_task_id"] == json!(input.project_task_id)
            && work.matches(&self.metadata)
            && (self.metadata["resource_uris"] == json!(input.resource_uris)
                || input.resource_uris.is_empty() && self.metadata["resource_uris"].is_null())
    }

    pub(crate) fn receipt(self, target: &Target) -> Receipt {
        Receipt {
            id: self.id,
            external_id: self.remote_message_id,
            room_id: target.room_id,
            text: visible_message_text(&self.text),
            status: self.status,
            created_at: self.created_at,
            topic_id: if self.topic_overridden {
                self.topic_id
            } else {
                target.topic_id.or(self.topic_id)
            },
            topic_overridden: self.topic_overridden,
            reply_to: self.reply_to,
            sender: Sender {
                id: target.sender_id,
                external_id: target.sender_external.clone(),
                display_name: if target.sender_name.is_empty() {
                    target.sender_external.clone()
                } else {
                    target.sender_name.clone()
                },
                is_ai: false,
                role: target.sender_role.clone(),
                joined_at: target.sender_joined,
                muted: target.sender_muted,
                agent_id: None,
                avatar_url: None,
            },
            direction: "inbound",
            is_mine: true,
            resource_uris: if self.metadata.get("rust_chat_file").is_some() {
                serde_json::from_value(self.metadata["chat_references"].clone()).unwrap_or_default()
            } else {
                serde_json::from_value(self.metadata["resource_uris"].clone()).unwrap_or_default()
            },
            mcp_presentations: [],
            files: self
                .attachment
                .and_then(|v| serde_json::from_value(v).ok())
                .unwrap_or_default(),
            deep_submission_id: None,
            interaction: None,
            interaction_answer: None,
        }
    }
}

#[derive(Serialize)]
pub(crate) struct Receipt {
    pub(crate) id: Uuid,
    external_id: String,
    room_id: Uuid,
    direction: &'static str,
    text: String,
    resource_uris: Vec<String>,
    mcp_presentations: [(); 0],
    deep_submission_id: Option<Uuid>,
    topic_id: Option<Uuid>,
    topic_overridden: bool,
    sender: Sender,
    reply_to: Option<String>,
    files: Vec<Value>,
    status: String,
    created_at: DateTime<Utc>,
    is_mine: bool,
    interaction: Option<Value>,
    interaction_answer: Option<Value>,
}

#[derive(Serialize)]
struct Sender {
    id: Uuid,
    external_id: String,
    display_name: String,
    avatar_url: Option<String>,
    is_ai: bool,
    agent_id: Option<i32>,
    role: String,
    joined_at: DateTime<Utc>,
    muted: bool,
}

pub(crate) async fn existing(
    db: &mut Tx<'_>,
    target: &Target,
    client_id: Uuid,
) -> Result<Option<JournalEntry>, sqlx::Error> {
    sqlx::query_as::<_, JournalEntry>(
        "SELECT id, remote_message_id, messenger_room_id, service_id, platform, requester_user_id,
                sender_messenger_user_id, text, reply_to, status, created_at, topic_id, topic_overridden,
                metadata, deleted_at IS NULL AS live,
                CASE WHEN metadata ? 'rust_chat_file' THEN (
                    SELECT jsonb_agg(jsonb_build_object('id',f.id,'name',stored.name,'kind',f.kind,'mime_type',f.mime_type,
                              'size_bytes',f.size_bytes,'uri',messenger_messages.metadata->'resource_uris'->>(l.position::int))
                              ORDER BY l.position)
                    FROM public.messenger_message_files l JOIN public.messenger_files f ON f.id=l.file_id
                    JOIN public.files stored ON stored.id=f.id AND stored.deleted_at IS NULL AND stored.purged_at IS NULL
                    JOIN public.file_user_access rights ON rights.user_id=$3 AND rights.file_id=f.id AND rights.in_chat
                    WHERE l.message_id=messenger_messages.id AND f.connection_id=$1 AND f.deleted_at IS NULL
                ) END AS attachment
         FROM public.messenger_messages
         WHERE connection_id = $1 AND remote_message_id = $2 AND direction = 'inbound' FOR SHARE",
    ).bind(target.connection_id).bind(client_id.to_string()).bind(target.requester).fetch_optional(&mut **db).await
}

pub(super) async fn chat_contact(
    db: &mut Tx<'_>,
    agent: i32,
    user: i32,
) -> Result<Option<Uuid>, InferenceError> {
    use crate::app::contact::reference::{ChatIdentity, chat_identity};
    match chat_identity(db,agent,user).await.map_err(|_| InferenceError::Storage)? {
        ChatIdentity::Linked(id) => Ok(Some(id)),
        ChatIdentity::Unlinked => Ok(None),
        ChatIdentity::Conflict => Err(InferenceError::Forbidden),
    }
}

pub(crate) async fn mark_voice_input(db: &mut Tx<'_>, message: Uuid, session: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE public.messenger_messages SET metadata=metadata || jsonb_build_object('voice_session_id',$2::uuid) WHERE id=$1")
        .bind(message).bind(session).execute(&mut **db).await?;
    Ok(())
}

/// The connection greeting is the only spoken message outside a Chat turn.
pub(crate) async fn record_greeting(
    db: &mut Tx<'_>,
    room: Uuid,
    user: i32,
    agent: i32,
    remote: &str,
    text: &str,
) -> Result<Option<Uuid>, sqlx::Error> {
    let target = text_target_for_snapshot(db, room, user).await?
        .filter(|t| t.agent_id == agent).ok_or(sqlx::Error::RowNotFound)?;

    let contact = chat_contact(db, agent, user).await.map_err(|_| sqlx::Error::RowNotFound)?;
    let id: Option<Uuid> = sqlx::query_scalar(
        "INSERT INTO public.messenger_messages (
           id, connection_id, service_id, platform, remote_message_id, direction, messenger_room_id,
           messenger_user_id, sender_messenger_user_id, requester_user_id, room_id, user_id,
           text, status, topic_id, contact_memory_item_id, created_at, created_by)
         VALUES (gen_random_uuid(), $1, $2, 'internal', $3, $4, $5, $6, $7, $8, $9, $10,
                 $11, $12, $13, $14, clock_timestamp(), $8)
         ON CONFLICT (connection_id, remote_message_id, direction) DO NOTHING RETURNING id"
    ).bind(target.connection_id).bind(target.service_id).bind(remote).bind("outbound")
     .bind(room).bind(target.sender_id).bind(target.agent_identity).bind(user).bind(target.locator)
     .bind(target.sender_external).bind(text).bind("delivered").bind(target.topic_id).bind(contact)
     .fetch_optional(&mut **db).await?;
    if let Some(message) = id {
        sqlx::query("UPDATE public.messenger_rooms SET updated_at=clock_timestamp() WHERE id=$1")
            .bind(room).execute(&mut **db).await?;
        super::notify_chat_message(db, room, &message.to_string(), true).await?;
    }
    Ok(id)
}

#[cfg(test)]
pub(crate) async fn insert(
    db: &mut Tx<'_>,
    target: &Target,
    input: &TextInput<'_>,
    image: Option<&ImageBinding>,
) -> Result<Option<Uuid>, InferenceError> {
    insert_with_work(db, target, input, image, None, None).await
}

pub(crate) async fn insert_with_work(
    db: &mut Tx<'_>,
    target: &Target,
    input: &TextInput<'_>,
    image: Option<&ImageBinding>,
    work: Option<WorkInput<'_>>,
    desktop: Option<Uuid>,
) -> Result<Option<Uuid>, InferenceError> {
    let mut metadata = json!({
        "sender_id": target.sender_external, "sender_display_name": target.sender_name,
        "sender_is_ai": false, "sender_agent_id": null, "sender_profile": {},
        "recipient_id": target.agent_external, "recipient_display_name": target.agent_name,
        "recipient_agent_id": target.agent_id, "recipient_is_ai": true, "language": input.language,
        "native_topic":"live",
    });
    if let Some(format) = input.format {
        metadata["chat_composer_text_format"] = json!(format);
    }
    if let Some(expected) = input.expected_deep {
        metadata["chat_expected_deep"] = json!(expected);
    }
    if let Some(service) = input.context_service {
        metadata["chat_context_service"] = json!(service);
    }
    if let Some(hash) = input.context_hash {
        metadata["chat_context_hash"] = json!(hash);
    }
    if let Some(task) = input.project_task_id {
        metadata["project_task_id"] = json!(task);
    }
    if let Some(workspace) = input.displayed_repository {
        metadata["rust_chat_displayed_repository"] = json!(workspace);
        metadata["repository_context"] = json!({
            "displayed_repository_uri": format!("galaris://code/{workspace}"),
        });
    }
    if let Some(source) = desktop {
        metadata["chat_desktop_screen_source"] = json!(source);
    }
    // The room already identifies the agent and the authenticated sender.
    // Only an explicit Work command carries a contact into task tracking.
    let contact = if let Some(work) = work {
        work.write_to(&mut metadata);
        chat_contact(db, target.agent_id, target.requester).await?
    } else {
        None
    };
    if !input.resource_uris.is_empty() {
        metadata["resource_uris"] = json!(input.resource_uris);
    }
    if let Some(image) = image {
        metadata["rust_native_image"] = json!(image);
    }
    // The round and inference reservation must finish in this transaction. No
    // committed inbound row can remain waiting for a separate admission.
    let id = sqlx::query_scalar(
        "INSERT INTO public.messenger_messages (id, connection_id, service_id, platform,
             remote_message_id, direction, messenger_room_id, messenger_user_id, sender_messenger_user_id,
             requester_user_id, room_id, user_id, text, reply_to, status, metadata, created_at, created_by, contact_memory_item_id)
         VALUES (gen_random_uuid(), $1, $2, 'internal', $3, 'inbound', $4, $5, $5, $6, $7, $8,
                 $9, $10, 'admitted', $11, clock_timestamp(), $6, $12)
         ON CONFLICT (connection_id, remote_message_id, direction) DO NOTHING RETURNING id",
    ).bind(target.connection_id).bind(target.service_id).bind(input.client_id.to_string())
     .bind(target.room_id).bind(target.sender_id).bind(target.requester).bind(&target.locator)
     .bind(&target.sender_external).bind(input.text).bind(input.reply).bind(metadata).bind(contact)
     .fetch_optional(&mut **db).await.map_err(|_| InferenceError::Storage)?;
    if let Some(message) = id {
        sqlx::query(
            "UPDATE public.messenger_rooms SET updated_at = clock_timestamp() WHERE id = $1",
        )
        .bind(target.room_id)
        .execute(&mut **db)
        .await.map_err(|_| InferenceError::Storage)?;
        super::notify_message(db, target.room_id, message, true).await.map_err(|_| InferenceError::Storage)?;
    }
    Ok(id)
}

pub(crate) fn visible_message_text(text: &str) -> String {
    let word = |character: char| character.is_alphanumeric() || character == '_';
    let mut visible = String::new();
    let mut start = 0;
    for (offset, _) in text.match_indices('@') {
        if text[..offset].chars().next_back().is_some_and(word) {
            continue;
        }
        let tag = &text[offset + 1..];
        let end = tag.find(|character| !word(character)).unwrap_or(tag.len());
        if !matches!(
            tag[..end].to_ascii_lowercase().as_str(),
            "work" | "eff" | "effort"
        ) {
            continue;
        }
        visible.push_str(&text[start..offset]);
        let rest = &tag[end..];
        start = text.len() - rest.trim_start_matches([' ', '\t']).len();
    }
    if start == 0 {
        return text.trim().to_owned();
    }
    visible.push_str(&text[start..]);
    visible.trim().to_owned()
}

/// Only resolve the authenticated requester's own admitted text. Keep a
/// digest of the references so the frozen prompt can include their context
/// without copying editor content into the Chat journal.
pub(crate) async fn lock_deep_message(
    db: &mut sqlx::PgConnection,
    message: Uuid,
    room: Uuid,
    requester: i32,
) -> Result<Option<(String, Option<String>, String)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT text,reply_to,encode(sha256(convert_to(jsonb_build_array(
                  topic_id,metadata->'resource_uris',metadata->'rust_chat_displayed_repository',
                  metadata->'chat_context_hash',metadata->'project_task_id')::text,'UTF8')),'hex')
         FROM public.messenger_messages
         WHERE id=$1 AND messenger_room_id=$2 AND requester_user_id=$3 AND text IS NOT NULL
           AND platform='internal' AND direction='inbound' AND status='admitted' AND deleted_at IS NULL
         FOR SHARE",
    )
    .bind(message)
    .bind(room)
    .bind(requester)
    .fetch_optional(db)
    .await
}

/// Two results are enough to reject an ambiguous image binding. A stored
/// descriptor still needs an exact role and current attachment grant.
pub(crate) async fn lock_images(
    db: &mut sqlx::PgConnection,
    ids: &[Uuid],
) -> Result<Vec<(Uuid, Value, Value)>, sqlx::Error> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_as(
        "SELECT id,metadata->'rust_native_image',coalesce(metadata->'resource_uris','[]'::jsonb)
         FROM public.messenger_messages WHERE id=ANY($1) AND deleted_at IS NULL
           AND metadata ? 'rust_native_image' LIMIT 2 FOR SHARE",
    )
    .bind(ids)
    .fetch_all(db)
    .await
}

pub(crate) struct HistoryLimits {
    pub messages: i64,
    chars: i32,
}

pub(crate) async fn history_limits(db: &mut Tx<'_>) -> Result<HistoryLimits, sqlx::Error> {
    use crate::core::params;
    const MESSAGES: &str = "MESSENGER_SESSION_MAX_MESSAGES";
    const CHARS: &str = "MESSENGER_SESSION_MAX_CHARS_PER_MESSAGE";
    let settings = params::stored_values_in(&mut **db, &[MESSAGES, CHARS]).await?;
    let limit = |name: &str| {
        params::normalized_runtime_value(name, settings.get(name).and_then(Option::as_deref))
            .and_then(|value| value.parse::<i64>().ok())
            .expect("integer history limit in parameter catalogue")
    };
    // PostgreSQL left() accepts int4, which already covers every stored text value.
    Ok(HistoryLimits {
        messages: limit(MESSAGES),
        chars: i32::try_from(limit(CHARS)).unwrap_or(i32::MAX),
    })
}

pub(crate) async fn history(
    db: &mut Tx<'_>,
    target: &Target,
    current: Uuid,
    clean_reply: fn(&mut String),
) -> Result<Vec<PromptMessage>, sqlx::Error> {
    let limits = history_limits(db).await?;
    let rows = sqlx::query_as::<_, (Uuid, String, String)>(
        "SELECT m.id, m.direction, left(m.text, $7)
         FROM public.messenger_messages m
         WHERE m.messenger_room_id = $1 AND m.connection_id = $2 AND m.service_id = $3
           AND m.platform = 'internal' AND m.deleted_at IS NULL AND m.id <> $6
           AND (m.text <> '' OR (m.direction='inbound' AND jsonb_typeof(m.metadata->'resource_uris')='array'))
           AND m.metadata->'conversation_output_pending' IS DISTINCT FROM 'true'::jsonb
           AND ((m.direction = 'inbound' AND m.status = 'admitted' AND m.sender_messenger_user_id = $4)
             OR (m.direction = 'outbound' AND m.status IN ('accepted','sent') AND m.sender_messenger_user_id = $5))
           AND NOT EXISTS (SELECT FROM public.deep_submissions d WHERE d.message_id = m.id AND d.state = 'toggle')
         ORDER BY m.journal_position DESC LIMIT $8 FOR SHARE OF m",
    ).bind(target.room_id).bind(target.connection_id).bind(target.service_id)
     .bind(target.sender_id).bind(target.agent_identity).bind(current)
     .bind(limits.chars).bind(limits.messages).fetch_all(&mut **db).await?;
    let entries = rows
        .into_iter()
        .rev()
        .map(|(id, direction, content)| (id, PromptMessage {
            role: if direction == "inbound" {
                PromptRole::User
            } else {
                PromptRole::Assistant
            },
            content,
        }))
        .collect();
    context::attributed(db, target.room_id, entries, Some(limits.chars as usize), context::Audience::Internal, clean_reply).await
}

#[cfg(test)]
#[path = "tests/native_input/mod.rs"]
pub(crate) mod tests;

/// Store the original topic separately so a later reclassification cannot
/// change the identity of a retried message.
pub(crate) async fn publish_post(
    db: &mut Tx<'_>,
    target: &Target,
    message: Uuid,
    topic: Option<Uuid>,
    source: Option<Value>,
    files: &[Uuid],
    references: &[String],
    process_reply: Option<(Uuid, i32)>,
) -> Result<(), sqlx::Error> {
    let mut metadata = json!({});
    if let Some(topic) = topic {
        metadata["chat_requested_topic"] = json!(topic);
        metadata["native_topic"] = json!("explicit");
    }
    if let Some(source) = source {
        metadata["rust_chat_file"] = source;
        metadata["chat_references"] = json!(references);
        if let Some((request, role)) = process_reply {
            metadata["process_upload"] = json!({"request":request,"role":role});
        }
    }
    if topic.is_some() || !files.is_empty() {
        sqlx::query(
            "UPDATE public.messenger_messages SET metadata=metadata||$2::jsonb,
               topic_id=$3, topic_overridden=($3 IS NOT NULL)
             WHERE id=$1 AND messenger_room_id=$4 AND connection_id=$5",
        )
        .bind(message)
        .bind(metadata)
        .bind(topic)
        .bind(target.room_id)
        .bind(target.connection_id)
        .execute(&mut **db)
        .await?;
    }
    if !files.is_empty() {
        attach_stored_files(db, message, target.connection_id, files).await?;
        let aliases: Vec<_> = files.iter().map(|&file| target.file_uri(file)).collect();
        crate::core::storage::add_aliases(db, files, &aliases).await?;
    }
    Ok(())
}

/// Publish the whole ordered selection in one statement. The left join makes
/// any missing or retired manifest violate the required file link, aborting
/// the entire selection instead of silently publishing a partial message.
pub(super) async fn attach_stored_files(
    db: &mut Tx<'_>,
    message: Uuid,
    connection: i32,
    files: &[Uuid],
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "WITH selected AS (
            SELECT id, (ordinality-1)::integer AS position
            FROM unnest($1::uuid[]) WITH ORDINALITY AS refs(id,ordinality)
         ), registered AS (
            INSERT INTO public.messenger_files(id,connection_id,name,mime_type,size_bytes,kind)
            SELECT f.id,$2,f.name,f.media_type,f.size_bytes,
                CASE WHEN f.media_type LIKE 'image/%' THEN 'image'
                     WHEN f.media_type LIKE 'audio/%' THEN 'audio'
                     WHEN f.media_type LIKE 'video/%' THEN 'video' ELSE 'other' END
            FROM selected JOIN public.files f ON f.id=selected.id
            WHERE f.backend='disk' AND f.deleted_at IS NULL AND f.purged_at IS NULL
            RETURNING id
         )
         INSERT INTO public.messenger_message_files(message_id,position,file_id)
         SELECT $3,selected.position,registered.id FROM selected LEFT JOIN registered USING(id)",
    )
    .bind(files)
    .bind(connection)
    .bind(message)
    .execute(&mut **db)
    .await?;
    Ok(())
}
