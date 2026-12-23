//! Personal Chat reads from the canonical Messenger journal.

use std::{collections::HashMap, fmt::Write as _};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{FromRow, Postgres, Transaction, types::Json};
use uuid::Uuid;

pub(crate) mod interactions;
mod identities;
pub(crate) use identities::authors;
pub(crate) mod delivery;
pub(crate) mod presentations;
pub(crate) mod questions;
mod room_scope;
pub(crate) use room_scope::{
    chat_membership, chat_room, lock_managed_message, managed_room, message_in_room, personal_room_agent, room_binding,
};
pub(super) use room_scope::{CHAT_MEMBERSHIP, enabled_channels};
pub(crate) mod repository;
pub(crate) mod summary;
pub(crate) mod talk;
pub(crate) mod tools;
pub(crate) mod topics;

type Tx<'a> = Transaction<'a, Postgres>;

#[derive(FromRow)]
pub(crate) struct Membership {
    pub(super) room_id: Uuid,
    external_id: String,
    label: String,
    pub(super) kind: String,
    topic_id: Option<Uuid>,
    pub(super) connection_id: i32,
    pub(super) connection_active: bool,
    pub(super) service_id: i32,
    pub(super) service_code: String,
    pub(super) source: Option<String>,
    pub(super) agent_view: bool,
    viewer_agent_id: Option<i32>,
    messenger_label: String,
    pub(crate) agent_id: i32,
    agent_name: String,
    viewer_id: i32,
    pub(super) identity_id: Uuid,
    pub(super) role: String,
    muted: bool,
    archived: bool,
    show_last_message: bool,
    read_through_position: Option<i64>,
}

pub(super) const PERSONAL_ROOM_COLUMNS: &str = "r.id AS room_id, r.external_id, r.kind, r.topic_id,
    COALESCE(NULLIF(m.custom_label, ''), r.label) AS label,
    c.id AS connection_id, c.active AS connection_active,
    s.id AS service_id, s.label AS messenger_label, a.id AS agent_id,
    s.code AS service_code, i.is_ai AS agent_view, i.agent_id AS viewer_agent_id,
    CASE WHEN s.code <> 'chat' THEN lower(trim(coalesce(nullif(s.messenger_config->>'service',''),s.code))) END AS source,
    COALESCE(NULLIF(trim(concat_ws(' ', a.first_name, a.last_name)), ''), a.code) AS agent_name,
    $1::integer AS viewer_id, i.id AS identity_id, m.role, m.muted, m.archived,
    m.show_last_message, m.read_through_position";

pub(super) const PERSONAL_ROOM_MEMBERSHIP: &str = "FROM public.messenger_rooms r
    JOIN public.connections c ON c.id = r.connection_id
    JOIN public.services s ON s.id = c.service_id AND s.code = 'chat'
    JOIN public.agents a ON a.id = c.agent_id AND a.deleted_at IS NULL
    JOIN public.messenger_room_users m ON m.room_id = r.id
    JOIN public.messenger_users i ON i.id = m.user_id AND i.service_id = s.id
         AND i.deleted_at IS NULL AND NOT i.is_ai
         AND (i.galaris_user_id = $1 OR
              (i.galaris_user_id IS NULL AND i.external_id = 'user:' || $1::integer::text))
    WHERE r.conversation_type = 'text' AND r.deleted_at IS NULL";

/// Read history under live membership even if the agent is no longer writable.
pub(crate) async fn membership(
    db: &mut Tx<'_>,
    room: Uuid,
    user: i32,
) -> Result<Option<Membership>, sqlx::Error> {
    lock_membership(db, room, user, "FOR SHARE OF r, c, s, a, m, i").await
}

/// A personal change serializes on the member row without a lock upgrade.
pub(super) async fn membership_for_update(
    db: &mut Tx<'_>,
    room: Uuid,
    user: i32,
) -> Result<Option<Membership>, sqlx::Error> {
    lock_membership(
        db,
        room,
        user,
        "FOR SHARE OF r, c, s, a, i FOR NO KEY UPDATE OF m",
    )
    .await
}

async fn lock_membership(
    db: &mut Tx<'_>,
    room: Uuid,
    user: i32,
    lock: &str,
) -> Result<Option<Membership>, sqlx::Error> {
    sqlx::query_as(&format!(
        "SELECT {PERSONAL_ROOM_COLUMNS} {PERSONAL_ROOM_MEMBERSHIP} AND r.id = $2
         ORDER BY i.galaris_user_id NULLS LAST, i.id LIMIT 1
         {lock}"
    ))
    .bind(user)
    .bind(room)
    .fetch_optional(&mut **db)
    .await
}

/// Verify that the chosen Agent is both managed and a member. The recipient
/// attached to the room's connection can be a different Agent.
pub(crate) async fn managed_viewer_room(
    db: &mut Tx<'_>,
    room: Uuid,
    viewer: i32,
    user: i32,
    global: bool,
) -> Result<Option<i32>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT c.agent_id FROM public.messenger_rooms r
         JOIN public.connections c ON c.id=r.connection_id
         JOIN public.agents recipient ON recipient.id=c.agent_id AND recipient.deleted_at IS NULL
         JOIN public.messenger_room_users m ON m.room_id=r.id
         JOIN public.messenger_users u ON u.id=m.user_id AND u.is_ai AND u.deleted_at IS NULL
         JOIN public.agents a ON a.id=u.agent_id AND a.deleted_at IS NULL
         WHERE r.id=$1 AND r.conversation_type='text' AND r.deleted_at IS NULL
           AND a.id=$2 AND (a.user_id=$3 OR $4)
         LIMIT 1 FOR SHARE OF r,c,recipient,m,u,a",
    )
    .bind(room)
    .bind(viewer)
    .bind(user)
    .bind(global)
    .fetch_optional(&mut **db)
    .await
}

/// Compatibility reads that are only visible to the native direct-room owner.
pub(crate) async fn direct_room_agent(
    db: &mut Tx<'_>,
    room: Uuid,
    requester: i32,
) -> Result<Option<i32>, sqlx::Error> {
    sqlx::query_scalar(&format!(
        "SELECT a.id {PERSONAL_ROOM_MEMBERSHIP}
         AND r.id = $2 AND r.kind = 'direct' AND m.role = 'owner'
         AND i.external_id = 'user:' || $1::integer::text
         FOR SHARE OF r, c, s, a, m, i",
    ))
    .bind(requester)
    .bind(room)
    .fetch_optional(&mut **db)
    .await
}

#[derive(Deserialize, FromRow, Serialize)]
struct Member {
    id: Uuid,
    external_id: String,
    display_name: String,
    avatar_url: Option<String>,
    is_ai: bool,
    agent_id: Option<i32>,
    role: String,
    joined_at: Option<DateTime<Utc>>,
    muted: bool,
}

#[derive(Deserialize, Serialize)]
struct Attachment {
    id: Uuid,
    #[serde(default)]
    uri: String,
    name: String,
    mime_type: String,
    size_bytes: Option<i64>,
    kind: String,
}

#[derive(FromRow)]
struct StoredMessage {
    room_id: Uuid,
    id: Uuid,
    external_id: String,
    direction: String,
    text: String,
    resource_uris: Option<Value>,
    stored_presentations: Option<String>,
    stored_prompt: Option<String>,
    recorded_answer: Option<Json<interactions::Answer>>,
    deep_submission: Option<String>,
    topic_id: Option<Uuid>,
    topic_overridden: bool,
    sender: Option<Json<Member>>,
    is_mine: bool,
    reply_to: Option<String>,
    files: Json<Vec<Attachment>>,
    status: String,
    created_at: DateTime<Utc>,
}

#[derive(Serialize)]
pub(super) struct Message {
    id: Uuid,
    external_id: String,
    room_id: Uuid,
    direction: String,
    text: String,
    resource_uris: Vec<String>,
    mcp_presentations: Vec<presentations::Presentation>,
    deep_submission_id: Option<Uuid>,
    deep_can_fork: bool,
    topic_id: Option<Uuid>,
    topic_overridden: bool,
    sender: Option<Member>,
    reply_to: Option<String>,
    files: Vec<Attachment>,
    status: String,
    created_at: DateTime<Utc>,
    is_mine: bool,
    interaction: Option<interactions::Prompt>,
    interaction_answer: Option<interactions::Answer>,
}

impl StoredMessage {
    fn project(
        self,
        membership: &Membership,
        avatar_url: Option<&str>,
        personal_projection: bool,
        rights: Option<interactions::Rights>,
    ) -> Message {
        let mut files = self.files.0;
        if !files.is_empty() {
            let locator = encode_locator(membership.external_id.trim());
            for file in &mut files {
                file.uri = format!("{}://{locator}/{}", membership.service_code, file.id);
            }
        }
        let mut sender = self.sender.map(|sender| sender.0);
        let is_mine = personal_projection && sender.as_ref().is_some_and(|person| {
            if membership.agent_view {
                person.is_ai && person.agent_id.is_some() && person.agent_id == membership.viewer_agent_id
            } else {
                !person.is_ai && self.is_mine
            }
        });
        if let Some(person) = sender.as_mut().filter(|person| self.is_mine && !person.is_ai) {
            person.avatar_url = avatar_url.map(str::to_owned);
        }
        Message {
            id: self.id,
            external_id: self.external_id,
            room_id: membership.room_id,
            direction: self.direction,
            text: super::native_input::visible_message_text(&self.text),
            resource_uris: self
                .resource_uris
                .as_ref()
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|uri| uri.as_str().map(str::to_owned))
                .collect(),
            mcp_presentations: self
                .stored_presentations
                .as_deref()
                .map(presentations::project)
                .unwrap_or_default(),
            deep_submission_id: self.deep_submission.and_then(|id| id.parse().ok()),
            deep_can_fork: false,
            topic_id: if self.topic_overridden {
                self.topic_id
            } else {
                membership.topic_id.or(self.topic_id)
            },
            topic_overridden: self.topic_overridden,
            sender,
            reply_to: self.reply_to,
            files,
            status: self.status,
            created_at: self.created_at,
            is_mine,
            interaction: self.stored_prompt.as_deref()
                .filter(|_| personal_projection)
                .and_then(|prompt| interactions::project(prompt, rights)),
            interaction_answer: self.recorded_answer.map(|answer| answer.0),
        }
    }
}

pub(crate) fn encode_locator(locator: &str) -> String {
    let mut encoded = String::new();
    for byte in locator.bytes() {
        if byte.is_ascii_alphanumeric() || b"!$&'()*+,-.;=@_~:".contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            write!(encoded, "%{byte:02X}").expect("writing to a String is infallible");
        }
    }
    encoded
}

macro_rules! visible_message {
    () => {
        "message.platform = 'internal' AND message.deleted_at IS NULL
         AND message.metadata->'conversation_output_pending' IS DISTINCT FROM 'true'::jsonb"
    };
}

pub(super) const VISIBLE_MESSAGES: &str = concat!(
    "message.messenger_room_id = $1
     AND message.connection_id = $2 AND (message.service_id = $3 OR message.service_id IS NULL) AND ",
    visible_message!(),
);

pub(super) const VISIBLE_SCOPED_MESSAGES: &str = concat!(
    "message.messenger_room_id = scope.room_id AND message.connection_id = scope.connection_id
     AND (message.service_id = scope.service_id OR message.service_id IS NULL) AND ",
    visible_message!(),
);

pub(super) const CHAT_VISIBLE_MESSAGES: &str =
    "message.messenger_room_id = scope.room_id AND message.connection_id = scope.connection_id
     AND (message.service_id = scope.service_id OR message.service_id IS NULL)
     AND (NOT scope.native OR message.platform = 'internal') AND message.deleted_at IS NULL
     AND message.metadata->'conversation_output_pending' IS DISTINCT FROM 'true'::jsonb";

// The speech path uses the same visible text and sender as history. It
// does not need attachments, presentations, prompts or a second message read.
const HISTORY_TEXT: &str = r"regexp_replace(message.text, '(?<!\w)@(work|eff(ort)?)\y[ \t]*', '', 'gi') AS text";
const HISTORY_PERSON: &str = "CASE WHEN sender.id IS NOT NULL THEN jsonb_build_object(
    'id', sender.id, 'external_id', sender.external_id,
    'display_name', COALESCE(NULLIF(sender.display_name, ''), sender.external_id),
    'avatar_url', NULL, 'is_ai', sender.is_ai, 'agent_id', sender.agent_id,
    'role', COALESCE(member.role, 'member'), 'joined_at', member.joined_at,
    'muted', COALESCE(member.muted, false)) END AS sender";
const HISTORY_SENDER: &str = "LEFT JOIN public.messenger_users sender ON sender.service_id = scope.service_id AND sender.id = COALESCE(
    message.sender_messenger_user_id,
    (SELECT historical.id FROM public.messenger_users historical WHERE historical.service_id = scope.service_id
        AND historical.external_id = CASE WHEN message.direction = 'inbound' THEN message.user_id
                                           ELSE message.metadata->>'sender_id' END))
LEFT JOIN public.messenger_room_users member ON member.room_id = scope.room_id AND member.user_id = sender.id";

async fn load_messages(
    db: &mut Tx<'_>,
    memberships: &[&Membership],
    offset: i64,
    limit: i64,
    selected: Option<&[Uuid]>,
) -> Result<Vec<StoredMessage>, sqlx::Error> {
    if memberships.is_empty() || limit == 0 {
        return Ok(Vec::new());
    }
    let prompt = interactions::PROJECTION;
    let mut messages: Vec<StoredMessage> = sqlx::query_as(&format!(
        r"SELECT scope.room_id, message.id, message.remote_message_id AS external_id, message.direction,
               {HISTORY_TEXT},
               CASE WHEN message.metadata ? 'rust_chat_file' THEN message.metadata->'chat_references' ELSE message.metadata->'resource_uris' END AS resource_uris,
               CASE WHEN scope.native AND message.direction = 'outbound'
                    THEN (message.metadata->'galaris.mcp-presentations/v1')::text END AS stored_presentations,
               choice.projected::text AS stored_prompt, answer.projected AS recorded_answer,
               CASE WHEN scope.native AND message.direction = 'outbound' THEN message.metadata->>'deep_submission' END AS deep_submission,
               message.topic_id, message.topic_overridden, message.reply_to, message.status, message.created_at,
               {HISTORY_PERSON},
               COALESCE(NOT sender.is_ai AND (sender.galaris_user_id = scope.viewer_id OR
                     (scope.native AND sender.external_id = 'user:' || scope.viewer_id::text)), false) AS is_mine,
               COALESCE((
                   SELECT jsonb_agg(jsonb_build_object('id', f.id, 'name', coalesce(stored.name,f.name), 'mime_type', f.mime_type,
                             'size_bytes', f.size_bytes, 'kind', f.kind) ORDER BY attachment.position)
                   FROM public.messenger_message_files attachment
                   JOIN public.messenger_files f ON f.id = attachment.file_id
                        AND f.connection_id = scope.connection_id AND f.deleted_at IS NULL
                   LEFT JOIN public.files stored ON stored.id=f.id AND stored.deleted_at IS NULL AND stored.purged_at IS NULL
                   WHERE attachment.message_id = message.id
                     AND (NOT scope.native OR EXISTS (
                        SELECT FROM public.file_context_access rights WHERE rights.file_id=f.id AND rights.in_chat
                         AND (rights.agent_id=scope.viewer_agent OR
                              (scope.viewer_agent IS NULL AND rights.user_id=scope.viewer_id))))
               ), '[]'::jsonb) AS files
        FROM unnest($1::uuid[], $2::integer[], $3::integer[], $6::uuid[], $7::integer[], $8::integer[], $9::boolean[], $11::integer[])
             AS scope(room_id, connection_id, service_id, identity_id, viewer_id, agent_id, native, viewer_agent)
        CROSS JOIN LATERAL (
            SELECT message.id, message.remote_message_id, message.direction, message.text, message.metadata, message.platform,
                   message.topic_id, message.topic_overridden, message.reply_to, message.status, message.created_at,
                   message.sender_messenger_user_id, message.user_id, message.service_id
            FROM public.messenger_messages message WHERE {CHAT_VISIBLE_MESSAGES}
              AND ($10::uuid[] IS NULL OR message.id = ANY($10))
            ORDER BY message.created_at DESC, message.id DESC OFFSET $4 LIMIT $5
        ) message
        {HISTORY_SENDER}
        LEFT JOIN LATERAL (
            SELECT {prompt} AS projected
            FROM public.messenger_interactions i
            WHERE message.platform='internal' AND message.direction = 'outbound' AND i.prompt_message_id = message.id::text
              AND i.connection_id = scope.connection_id AND i.service_id = message.service_id AND i.agent_id = scope.agent_id
              AND i.room_id = scope.room_id::text
              AND (i.user_id IS NULL OR i.user_id = 'user:' || scope.viewer_id::text)
            ORDER BY i.created_at DESC, i.id DESC LIMIT 1
        ) choice ON true
        LEFT JOIN LATERAL (
            SELECT jsonb_build_object(
                'title', i.title, 'reference', i.reference, 'answer', entry.option->>'label'
            ) AS projected
            FROM public.messenger_interactions i
            CROSS JOIN LATERAL jsonb_array_elements(
                CASE WHEN jsonb_typeof(i.options) = 'array' THEN i.options ELSE '[]'::jsonb END
            ) WITH ORDINALITY AS entry(option, position)
            WHERE message.platform='internal' AND message.direction = 'inbound' AND i.reference = message.metadata->>'interaction_reference'
              AND i.connection_id = scope.connection_id AND i.service_id = message.service_id AND i.agent_id = scope.agent_id
              AND i.room_id = scope.room_id::text
              AND (i.user_id IS NULL OR i.user_id = 'user:' || scope.viewer_id::text)
              AND jsonb_typeof(message.metadata->'interaction_reference') = 'string'
              AND jsonb_typeof(message.metadata->'selected_option_id') = 'string'
              AND entry.option->'id' = message.metadata->'selected_option_id'
              AND jsonb_typeof(entry.option->'label') = 'string'
            ORDER BY entry.position LIMIT 1
        ) answer ON true
        ORDER BY array_position($10::uuid[], message.id), message.created_at ASC, message.id ASC"
    ))
    .bind(memberships.iter().map(|member| member.room_id).collect::<Vec<_>>())
    .bind(memberships.iter().map(|member| member.connection_id).collect::<Vec<_>>())
    .bind(memberships.iter().map(|member| member.service_id).collect::<Vec<_>>())
    .bind(offset)
    .bind(limit)
    .bind(memberships.iter().map(|member| member.identity_id).collect::<Vec<_>>())
    .bind(memberships.iter().map(|member| member.viewer_id).collect::<Vec<_>>())
    .bind(memberships.iter().map(|member| member.agent_id).collect::<Vec<_>>())
    .bind(memberships.iter().map(|member| member.source.is_none()).collect::<Vec<_>>())
    .bind(selected)
    .bind(memberships.iter().map(|member| member.viewer_agent_id).collect::<Vec<_>>())
    .fetch_all(&mut **db)
    .await?;
    let sources: HashMap<_, _> = memberships
        .iter()
        .filter_map(|m| Some((m.room_id, m.source.as_deref()?)))
        .collect();
    if !sources.is_empty() {
        let senders = messages
            .iter_mut()
            .filter_map(|message| {
                let source = *sources.get(&message.room_id)?;
                Some((source, &mut message.sender.as_mut()?.0))
            })
            .collect();
        identities::enrich(db, senders).await?;
    }
    Ok(messages)
}

/// Retrieve the exact text visible in history and its projected speaker.
/// Hold the journal row through admission so a concurrent edit or removal
/// cannot replace the message between selection and the provider reservation.
pub(crate) async fn visible_message_with_agent(
    db: &mut Tx<'_>,
    membership: &Membership,
    id: Uuid,
) -> Result<Option<(String, Option<i32>)>, sqlx::Error> {
    let stored = sqlx::query_as::<_, (String, Option<Json<Member>>)>(&format!(
        "SELECT {HISTORY_TEXT}, {HISTORY_PERSON}
         FROM public.messenger_messages message
         CROSS JOIN (SELECT $1::uuid AS room_id, $2::integer AS connection_id,
                            $3::integer AS service_id, $4::boolean AS native) scope
         {HISTORY_SENDER}
         WHERE {CHAT_VISIBLE_MESSAGES} AND message.id=$5 FOR SHARE OF message"
    ))
    .bind(membership.room_id)
    .bind(membership.connection_id)
    .bind(membership.service_id)
    .bind(membership.source.is_none())
    .bind(id)
    .fetch_optional(&mut **db)
    .await?;
    let Some((text, mut sender)) = stored else {
        return Ok(None);
    };
    if let (Some(source), Some(person)) = (membership.source.as_deref(), sender.as_mut()) {
        identities::enrich(db, vec![(source, &mut person.0)]).await?;
    }
    let agent = sender.filter(|sender| sender.is_ai).and_then(|sender| sender.agent_id);
    Ok(Some((text, agent)))
}

pub(super) async fn room_previews(
    db: &mut Tx<'_>,
    memberships: &[&Membership],
) -> Result<HashMap<Uuid, Message>, sqlx::Error> {
    let scopes: HashMap<_, _> = memberships
        .iter()
        .map(|member| (member.room_id, *member))
        .collect();
    Ok(load_messages(db, memberships, 0, 1, None)
        .await?
        .into_iter()
        .map(|message| {
            let room_id = message.room_id;
            (room_id, message.project(scopes[&room_id], None, false, None))
        })
        .collect())
}

#[derive(Serialize)]
pub(crate) struct MessagePage {
    items: Vec<Message>,
    total: i64,
    page: i64,
    page_size: i64,
    provider_history: bool,
    history_has_more: bool,
    history_next_cursor: Option<String>,
}

impl MessagePage {
    pub(crate) fn deep_submission_ids(&self) -> Vec<Uuid> {
        self.items
            .iter()
            .filter_map(|message| message.deep_submission_id)
            .collect()
    }

    pub(crate) fn mark_forkable(&mut self, forkable: &std::collections::HashSet<Uuid>) {
        for message in &mut self.items {
            message.deep_can_fork = message
                .deep_submission_id
                .is_some_and(|id| forkable.contains(&id));
        }
    }
}

impl Membership {
    pub(crate) fn history_connection(&self) -> Option<i32> {
        (self.connection_active && self.source.as_deref() == Some("nextcloud_talk"))
            .then_some(self.connection_id)
    }
}

pub(crate) async fn list(
    db: &mut Tx<'_>,
    membership: &Membership,
    actor: &crate::core::user::Actor,
    page: i64,
    page_size: i64,
    provider: Option<&talk::Page>,
    has_cursor: bool,
) -> Result<MessagePage, sqlx::Error> {
    let total = sqlx::query_scalar(&format!(
        "SELECT count(*) FROM public.messenger_messages message
         CROSS JOIN (SELECT $1::uuid AS room_id, $2::integer AS connection_id,
                            $3::integer AS service_id, $4::boolean AS native) scope
         WHERE {CHAT_VISIBLE_MESSAGES}"
    ))
    .bind(membership.room_id)
    .bind(membership.connection_id)
    .bind(membership.service_id)
    .bind(membership.source.is_none())
    .fetch_one(&mut **db)
    .await?;
    let selected = provider.filter(|_| has_cursor).map(|p| p.messages.as_slice());
    let rows = load_messages(
        db,
        &[membership],
        if selected.is_some() { 0 } else { (page - 1).saturating_mul(page_size) },
        selected.map_or(page_size, |ids| ids.len() as i64),
        selected,
    )
    .await?;
    let rights = if !membership.agent_view && rows.iter().any(|message| message.stored_prompt.is_some()) {
        Some(interactions::rights(db, actor).await?)
    } else {
        None
    };
    let items = rows.into_iter()
        .map(|message| message.project(membership, actor.user.avatar_url.as_deref(), true, rights))
        .collect();
    Ok(MessagePage {
        items,
        total,
        page,
        page_size,
        provider_history: provider.is_some(),
        history_has_more: provider.is_some_and(|p| p.has_more),
        history_next_cursor: provider.and_then(|p| p.next_cursor.clone()),
    })
}

#[derive(Serialize)]
pub(crate) struct Room {
    id: Uuid,
    external_id: String,
    label: String,
    kind: String,
    conversation_type: &'static str,
    topic_id: Option<Uuid>,
    connection_id: i32,
    agent_id: i32,
    agent_name: String,
    agent_active: bool,
    source: Option<String>,
    #[serde(skip)]
    connection_active: bool,
    messenger_label: String,
    messenger_active: bool,
    writable: bool,
    role: String,
    muted: bool,
    unread_count: i64,
    pending_question_until: Option<DateTime<Utc>>,
    pending_question_without_deadline: bool,
    show_last_message: bool,
    archived: bool,
    last_message: Option<Message>,
    members: Vec<Member>,
}

pub(super) struct RoomActivity {
    pub transport_active: bool,
    pub messenger_active: bool,
    pub expected_agent: bool,
    pub dialogue_allowed: bool,
    pub unread_count: i64,
}

impl Room {
    pub(super) fn project(
        membership: Membership,
        activity: RoomActivity,
        last_message: Option<Message>,
    ) -> Self {
        let agent_active =
            membership.source.is_none() && membership.role == "owner" && activity.transport_active && activity.expected_agent;
        let writable = membership.kind == "direct" && agent_active && activity.dialogue_allowed;
        let label = membership.channel_label();
        Self {
            id: membership.room_id,
            external_id: membership.external_id,
            label: membership.label,
            kind: membership.kind,
            conversation_type: "text",
            topic_id: membership.topic_id,
            connection_id: membership.connection_id,
            agent_id: membership.agent_id,
            agent_name: membership.agent_name,
            agent_active,
            connection_active: membership.connection_active,
            messenger_label: label.map_or(membership.messenger_label, str::to_owned),
            source: membership.source,
            messenger_active: activity.messenger_active,
            writable,
            role: membership.role,
            muted: membership.muted,
            unread_count: activity.unread_count,
            pending_question_until: None,
            pending_question_without_deadline: false,
            show_last_message: membership.show_last_message,
            archived: membership.archived,
            last_message,
            members: Vec::new(),
        }
    }
}

pub(crate) async fn room(
    db: &mut Tx<'_>,
    membership: Membership,
    dialogue_allowed: bool,
) -> Result<Room, sqlx::Error> {
    let channels = room_channels(db, &membership).await?;
    project_room(db, membership, dialogue_allowed, &channels).await
}

async fn room_channels(db: &mut Tx<'_>, membership: &Membership) -> Result<Vec<String>, sqlx::Error> {
    if membership.source.is_some() {
        return enabled_channels(db).await;
    }
    let raw = super::catalogue::lock_channels(db).await?;
    Ok(questions::enabled_channels(raw.as_deref()))
}

async fn project_room(
    db: &mut Tx<'_>,
    membership: Membership,
    dialogue_allowed: bool,
    channels: &[String],
) -> Result<Room, sqlx::Error> {
    let mut members: Vec<Member> = sqlx::query_as(
        "SELECT i.id, i.external_id, COALESCE(NULLIF(i.display_name, ''), i.external_id) AS display_name,
                NULL::text AS avatar_url, i.is_ai, i.agent_id, m.role, m.joined_at, m.muted
         FROM public.messenger_room_users m
         JOIN public.messenger_users i ON i.id = m.user_id AND i.service_id = $2 AND i.deleted_at IS NULL
         WHERE m.room_id = $1 AND ($5 OR i.id = $3 OR (i.is_ai AND i.agent_id = $4))
         ORDER BY m.joined_at, i.display_name, i.id",
    )
    .bind(membership.room_id)
    .bind(membership.service_id)
    .bind(membership.identity_id)
    .bind(membership.agent_id)
    .bind(membership.source.is_some())
    .fetch_all(&mut **db)
    .await?;
    if let Some(source) = membership.source.as_deref() {
        identities::enrich(db, members.iter_mut().map(|member| (source, member)).collect()).await?;
    }
    if !dialogue_allowed {
        members.retain(|member| member.agent_id != Some(membership.agent_id));
    }
    let setting = include_str!("channel_setting.sql");
    let enabled = include_str!("channel_enabled.sql");
    let (expected_agent, unread_count, transport_active) = sqlx::query_as::<_, (bool, i64, bool)>(&format!(
        "SELECT
            (SELECT count(*) = 1 AND COALESCE(bool_and(i.agent_id = $7), false)
             FROM public.messenger_room_users m JOIN public.messenger_users i ON i.id = m.user_id
             WHERE m.room_id = $1 AND i.is_ai AND i.deleted_at IS NULL),
            CASE WHEN $8 THEN 0 ELSE (
                SELECT count(*) FROM public.messenger_messages message
                CROSS JOIN (SELECT $1::uuid AS room_id, $2::integer AS connection_id,
                                   $3::integer AS service_id, $6::boolean AS native) scope
                WHERE {CHAT_VISIBLE_MESSAGES}
                AND counts_as_unread AND journal_position > $4 AND sender_messenger_user_id IS DISTINCT FROM $5
            ) END,
            CASE WHEN $9 AND $6 THEN EXISTS (
                SELECT FROM public.connections c JOIN public.services s ON s.id=c.service_id
                {setting} WHERE c.id=$2 AND s.id=$3 AND {enabled}
            ) ELSE $9 END"
    ))
    .bind(membership.room_id)
    .bind(membership.connection_id)
    .bind(membership.service_id)
    .bind(membership.read_through_position.unwrap_or_default())
    .bind(membership.identity_id)
    .bind(membership.source.is_none())
    .bind(membership.agent_id)
    .bind(membership.archived)
    .bind(membership.connection_active)
    .fetch_one(&mut **db)
    .await?;
    let messenger_active = transport_active && membership.channel_active(channels);
    let last_message = load_messages(db, &[&membership], 0, 1, None)
        .await?
        .pop()
        .map(|message| message.project(&membership, None, false, None));
    let activity = RoomActivity {
        transport_active,
        messenger_active,
        expected_agent,
        dialogue_allowed,
        unread_count,
    };
    let mut room = Room::project(membership, activity, last_message);
    room.members = members;
    Ok(room)
}
