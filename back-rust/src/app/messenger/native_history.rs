//! Personal Chat reads from the canonical Messenger journal.

use std::{collections::HashMap, fmt::Write as _};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{FromRow, Postgres, Transaction, types::Json};
use uuid::Uuid;

use super::native_input::{channel_enabled, connection_channel_enabled};

mod interactions;
mod presentations;

type Tx<'a> = Transaction<'a, Postgres>;

#[derive(FromRow)]
pub(crate) struct Membership {
    pub(super) room_id: Uuid,
    external_id: String,
    label: String,
    kind: String,
    topic_id: Option<Uuid>,
    pub(super) connection_id: i32,
    pub(super) connection_active: bool,
    pub(super) service_id: i32,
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

/// A read marker serializes directly on the member row. Taking a read lock
/// first would require concurrent markers to upgrade their locks together.
pub(super) async fn membership_for_read_marker(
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
    ) -> Message {
        let mut files = self.files.0;
        if !files.is_empty() {
            let locator = encode_locator(membership.external_id.trim());
            for file in &mut files {
                file.uri = format!("chat://{locator}/{}", file.id);
            }
        }
        let mut sender = self.sender.map(|sender| sender.0);
        let is_mine = self.is_mine && personal_projection;
        if let Some(person) = sender.as_mut().filter(|_| is_mine) {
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
            interaction: self
                .stored_prompt
                .as_deref()
                .filter(|_| personal_projection)
                .and_then(interactions::project),
            interaction_answer: self.recorded_answer.map(|answer| answer.0),
        }
    }
}

fn encode_locator(locator: &str) -> String {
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

async fn load_messages(
    db: &mut Tx<'_>,
    memberships: &[&Membership],
    offset: i64,
    limit: i64,
) -> Result<Vec<StoredMessage>, sqlx::Error> {
    if memberships.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_as(&format!(
        r"SELECT scope.room_id, message.id, message.remote_message_id AS external_id, message.direction,
               regexp_replace(message.text, '(?<!\w)@(task|eff(ort)?)\y[ \t]*', '', 'gi') AS text,
               message.metadata->'resource_uris' AS resource_uris,
               CASE WHEN message.direction = 'outbound'
                    THEN (message.metadata->'galaris.mcp-presentations/v1')::text END AS stored_presentations,
               choice.projected::text AS stored_prompt, answer.projected AS recorded_answer,
               CASE WHEN message.direction = 'outbound' THEN message.metadata->>'deep_submission' END AS deep_submission,
               message.topic_id, message.topic_overridden, message.reply_to, message.status, message.created_at,
               CASE WHEN sender.id IS NOT NULL THEN jsonb_build_object(
                   'id', sender.id, 'external_id', sender.external_id,
                   'display_name', COALESCE(NULLIF(sender.display_name, ''), sender.external_id),
                   'avatar_url', NULL, 'is_ai', sender.is_ai, 'agent_id', sender.agent_id,
                   'role', COALESCE(member.role, 'member'), 'joined_at', member.joined_at,
                   'muted', COALESCE(member.muted, false)) END AS sender,
               COALESCE(NOT sender.is_ai AND (sender.id = scope.identity_id OR sender.galaris_user_id = scope.viewer_id), false) AS is_mine,
               COALESCE((
                   SELECT jsonb_agg(jsonb_build_object('id', f.id, 'name', f.name, 'mime_type', f.mime_type,
                             'size_bytes', f.size_bytes, 'kind', f.kind) ORDER BY attachment.position)
                   FROM public.messenger_message_files attachment
                   JOIN public.messenger_files f ON f.id = attachment.file_id
                        AND f.connection_id = scope.connection_id AND f.deleted_at IS NULL
                   WHERE attachment.message_id = message.id
               ), '[]'::jsonb) AS files
        FROM unnest($1::uuid[], $2::integer[], $3::integer[], $6::uuid[], $7::integer[], $8::integer[])
             AS scope(room_id, connection_id, service_id, identity_id, viewer_id, agent_id)
        CROSS JOIN LATERAL (
            SELECT message.id, message.remote_message_id, message.direction, message.text, message.metadata,
                   message.topic_id, message.topic_overridden, message.reply_to, message.status, message.created_at,
                   message.sender_messenger_user_id, message.user_id, message.service_id
            FROM public.messenger_messages message WHERE {VISIBLE_SCOPED_MESSAGES}
            ORDER BY message.created_at DESC, message.id DESC OFFSET $4 LIMIT $5
        ) message
        LEFT JOIN public.messenger_users sender ON sender.service_id = scope.service_id AND sender.id = COALESCE(
            message.sender_messenger_user_id,
            (SELECT historical.id FROM public.messenger_users historical WHERE historical.service_id = scope.service_id
                AND historical.external_id = CASE WHEN message.direction = 'inbound' THEN message.user_id
                                                   ELSE message.metadata->>'sender_id' END))
        LEFT JOIN public.messenger_room_users member ON member.room_id = scope.room_id AND member.user_id = sender.id
        LEFT JOIN LATERAL (
            SELECT jsonb_build_object(
                'id', i.id, 'reference', i.reference, 'title', i.title, 'body', i.body,
                'kind', i.kind, 'options', i.options, 'free_text', i.free_text,
                'status', i.status, 'expires_at', i.expires_at,
                'selected_option', i.resolution->'option_id'
            ) AS projected
            FROM public.messenger_interactions i
            WHERE message.direction = 'outbound' AND i.prompt_message_id = message.id::text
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
            WHERE message.direction = 'inbound' AND i.reference = message.metadata->>'interaction_reference'
              AND i.connection_id = scope.connection_id AND i.service_id = message.service_id AND i.agent_id = scope.agent_id
              AND i.room_id = scope.room_id::text
              AND (i.user_id IS NULL OR i.user_id = 'user:' || scope.viewer_id::text)
              AND jsonb_typeof(message.metadata->'interaction_reference') = 'string'
              AND jsonb_typeof(message.metadata->'selected_option_id') = 'string'
              AND entry.option->'id' = message.metadata->'selected_option_id'
              AND jsonb_typeof(entry.option->'label') = 'string'
            ORDER BY entry.position LIMIT 1
        ) answer ON true
        ORDER BY message.created_at ASC, message.id ASC"
    ))
    .bind(memberships.iter().map(|member| member.room_id).collect::<Vec<_>>())
    .bind(memberships.iter().map(|member| member.connection_id).collect::<Vec<_>>())
    .bind(memberships.iter().map(|member| member.service_id).collect::<Vec<_>>())
    .bind(offset)
    .bind(limit)
    .bind(memberships.iter().map(|member| member.identity_id).collect::<Vec<_>>())
    .bind(memberships.iter().map(|member| member.viewer_id).collect::<Vec<_>>())
    .bind(memberships.iter().map(|member| member.agent_id).collect::<Vec<_>>())
    .fetch_all(&mut **db)
    .await
}

pub(super) async fn room_previews(
    db: &mut Tx<'_>,
    memberships: &[&Membership],
) -> Result<HashMap<Uuid, Message>, sqlx::Error> {
    let scopes: HashMap<_, _> = memberships
        .iter()
        .map(|member| (member.room_id, *member))
        .collect();
    Ok(load_messages(db, memberships, 0, 1)
        .await?
        .into_iter()
        .map(|message| {
            let room_id = message.room_id;
            (room_id, message.project(scopes[&room_id], None, false))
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

pub(crate) async fn list(
    db: &mut Tx<'_>,
    membership: &Membership,
    avatar_url: Option<&str>,
    page: i64,
    page_size: i64,
) -> Result<MessagePage, sqlx::Error> {
    let total = sqlx::query_scalar(&format!(
        "SELECT count(*) FROM public.messenger_messages message WHERE {VISIBLE_MESSAGES}"
    ))
    .bind(membership.room_id)
    .bind(membership.connection_id)
    .bind(membership.service_id)
    .fetch_one(&mut **db)
    .await?;
    let items = load_messages(
        db,
        &[membership],
        (page - 1).saturating_mul(page_size),
        page_size,
    )
    .await?
    .into_iter()
    .map(|message| message.project(membership, avatar_url, true))
    .collect();
    Ok(MessagePage {
        items,
        total,
        page,
        page_size,
        provider_history: false,
        history_has_more: false,
        history_next_cursor: None,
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
    source: Option<()>,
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
            membership.role == "owner" && activity.transport_active && activity.expected_agent;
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
            source: None,
            messenger_label: membership.messenger_label,
            messenger_active: activity.messenger_active,
            writable: agent_active && activity.dialogue_allowed,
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
    let members = sqlx::query_as(
        "SELECT i.id, i.external_id, COALESCE(NULLIF(i.display_name, ''), i.external_id) AS display_name,
                NULL::text AS avatar_url, i.is_ai, i.agent_id, m.role, m.joined_at, m.muted
         FROM public.messenger_room_users m
         JOIN public.messenger_users i ON i.id = m.user_id AND i.service_id = $2 AND i.deleted_at IS NULL
         WHERE m.room_id = $1 AND (i.id = $3 OR ($4 AND i.is_ai AND i.agent_id = $5))
         ORDER BY m.joined_at, i.display_name, i.id",
    )
    .bind(membership.room_id)
    .bind(membership.service_id)
    .bind(membership.identity_id)
    .bind(dialogue_allowed)
    .bind(membership.agent_id)
    .fetch_all(&mut **db)
    .await?;
    let transport_active = membership.connection_active
        && connection_channel_enabled(db, membership.service_id, membership.connection_id).await?;
    let messenger_active = transport_active && channel_enabled(db).await?;
    let expected_agent: bool = sqlx::query_scalar(
        "SELECT count(*) = 1 AND COALESCE(bool_and(i.agent_id = $2), false)
         FROM public.messenger_room_users m JOIN public.messenger_users i ON i.id = m.user_id
         WHERE m.room_id = $1 AND i.is_ai AND i.deleted_at IS NULL",
    )
    .bind(membership.room_id)
    .bind(membership.agent_id)
    .fetch_one(&mut **db)
    .await?;
    let unread_count = if membership.archived {
        0
    } else {
        sqlx::query_scalar(&format!(
            "SELECT count(*) FROM public.messenger_messages message WHERE {VISIBLE_MESSAGES}
             AND counts_as_unread AND journal_position > $4 AND sender_messenger_user_id IS DISTINCT FROM $5"
        ))
        .bind(membership.room_id)
        .bind(membership.connection_id)
        .bind(membership.service_id)
        .bind(membership.read_through_position.unwrap_or_default())
        .bind(membership.identity_id)
        .fetch_one(&mut **db)
        .await?
    };
    let last_message = load_messages(db, &[&membership], 0, 1)
        .await?
        .pop()
        .map(|message| message.project(&membership, None, false));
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
