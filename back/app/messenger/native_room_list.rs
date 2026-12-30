//! List personal Chat rooms and counterparties from the canonical Messenger journal.

use std::collections::{HashMap, HashSet};

use serde::Serialize;
use sqlx::{FromRow, Postgres, Transaction};
use uuid::Uuid;
use crate::core::user::Actor;

use crate::app::agent::dialogue::human_dialogue_subset;

use super::{
    native_history::{
        Membership, PERSONAL_ROOM_COLUMNS, CHAT_MEMBERSHIP, Room, RoomActivity,
        CHAT_VISIBLE_MESSAGES, room_previews, questions, enabled_channels,
    },
};

type Tx<'a> = Transaction<'a, Postgres>;

pub(crate) struct RoomFilters<'a> {
    pub agent: Option<i32>,
    pub global: bool,
    pub include_external: bool,
    pub context_agents: Option<&'a [i32]>,
    pub page: i64,
    pub page_size: i64,
    pub search: &'a str,
    pub include_archived: bool,
    pub recent_days: Option<i32>,
    pub unread_only: bool,
    pub participant: Option<&'a str>,
}

type ProviderKey = (i32, Uuid, String);

impl RoomPage {
    pub(crate) fn providers(&self) -> Vec<ProviderKey> {
        self.items.iter().filter_map(Room::provider_key).collect()
    }

    pub(crate) fn apply_counts(&mut self, counts: &HashMap<ProviderKey, i64>) {
        for room in &mut self.items {
            if let Some(count) = room.provider_key().and_then(|key| counts.get(&key)) {
                room.refresh_unread(*count);
            }
        }
    }
}

#[derive(Serialize)]
pub(crate) struct RoomPage {
    items: Vec<Room>,
    total: i64,
    page: i64,
    page_size: i64,
}

#[derive(FromRow)]
struct Entry {
    #[sqlx(flatten)]
    membership: Membership,
    agent_owner: i32,
    unread_count: i64,
    expected_agent: bool,
    transport_active: bool,
    total: i64,
}

const UNREAD: &str = "message.counts_as_unread
    AND message.journal_position > COALESCE(scope.read_through_position, 0)
    AND message.sender_messenger_user_id IS DISTINCT FROM scope.identity_id";

const PARTICIPANTS: &str = "SELECT scope.room_id, 'agent:' || scope.agent_id::text AS value,
                                  scope.agent_name AS label
                           FROM memberships scope
                           WHERE scope.agent_id IS DISTINCT FROM scope.viewer_agent
                           UNION ALL
                           SELECT scope.room_id,
                              CASE WHEN peer.agent_id IS NOT NULL THEN 'agent:' || peer.agent_id::text
                                   WHEN peer.galaris_user_id IS NOT NULL THEN 'user:' || peer.galaris_user_id::text
                                   ELSE 'member:' || peer.id::text END,
                              peer.display_name
                           FROM memberships scope
                           JOIN public.messenger_room_users member ON member.room_id = scope.room_id
                           JOIN public.messenger_users peer ON peer.id = member.user_id AND peer.service_id = scope.service_id
                                AND peer.deleted_at IS NULL AND peer.id <> scope.identity_id
                                AND CASE WHEN scope.viewer_agent IS NOT NULL
                                    THEN peer.agent_id IS DISTINCT FROM scope.viewer_agent
                                    ELSE peer.galaris_user_id IS DISTINCT FROM $1
                                      AND (NOT scope.native OR peer.external_id <> 'user:' || $1::integer::text)
                                    END";

fn memberships() -> String {
    format!(
        "SELECT DISTINCT ON (r.id) {PERSONAL_ROOM_COLUMNS}, r.updated_at, a.user_id AS agent_owner,
             $2::integer AS viewer_agent, s.code='chat' AS native
         {CHAT_MEMBERSHIP}
         AND ($2 IS NULL OR $3 OR a.user_id=$1)
         AND s.code <> 'mail' AND ($4 OR s.code='chat')
         ORDER BY r.id, i.galaris_user_id NULLS LAST, i.id"
    )
}

#[derive(FromRow, Serialize)]
pub(crate) struct RoomParticipant {
    value: String,
    label: String,
}

/// Search authorized text history, including inactive external accounts. Only
/// native Chat has a trusted user:<id> alias for unlinked historical identities.
pub(crate) async fn list_participants(
    db: &mut Tx<'_>,
    viewer: i32,
    agent: Option<i32>,
    global: bool,
    search: &str,
) -> Result<Vec<RoomParticipant>, sqlx::Error> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "WITH memberships AS (
           SELECT r.id AS room_id, i.id AS identity_id, s.id AS service_id, a.id AS agent_id,
                  COALESCE(NULLIF(trim(concat_ws(' ',a.first_name,a.last_name)),''),a.code) AS agent_name,
                  $3::integer AS viewer_agent, s.code='chat' AS native
           FROM public.messenger_users i
           JOIN public.messenger_room_users m ON m.user_id=i.id
           JOIN public.messenger_rooms r ON r.id=m.room_id
           JOIN public.connections c ON c.id=r.connection_id AND c.service_id=i.service_id
           JOIN public.services s ON s.id=c.service_id
           JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
           WHERE i.deleted_at IS NULL AND r.deleted_at IS NULL
             AND r.conversation_type='text' AND s.code <> 'mail'
             AND (($3 IS NULL AND NOT i.is_ai AND (i.galaris_user_id=$1 OR
                    (i.galaris_user_id IS NULL AND s.code='chat' AND i.external_id='user:'||$1::integer::text)))
               OR ($3 IS NOT NULL AND i.is_ai AND i.agent_id=$3 AND ($4 OR a.user_id=$1)))
         ), participants AS ({PARTICIPANTS})
         SELECT value, min(label) AS label FROM participants
         WHERE label <> '' AND strpos(lower(label), lower($2)) > 0
         GROUP BY value ORDER BY lower(min(label)), value"
    )))
    .bind(viewer)
    .bind(search.trim())
    .bind(agent)
    .bind(global)
    .fetch_all(&mut **db)
    .await
}

pub(crate) async fn list(
    db: &mut Tx<'_>,
    actor: &Actor,
    filters: RoomFilters<'_>,
) -> Result<RoomPage, sqlx::Error> {
    let viewer = actor.user.id;
    let search = format!("%{}%", filters.search.trim());
    // Pick the linked membership before applying any per-member preferences.
    // A compatible historical identity is used only if it has no linked user.
    let scoped = format!(
        "WITH memberships AS ({}), participants AS ({PARTICIPANTS}), candidates AS (
           SELECT scope.*, recent.created_at AS last_activity
           FROM memberships scope
           LEFT JOIN LATERAL (
             SELECT message.created_at FROM public.messenger_messages message
             WHERE $7::integer IS NOT NULL AND {CHAT_VISIBLE_MESSAGES}
             ORDER BY message.created_at DESC, message.id DESC LIMIT 1
           ) recent ON true
           WHERE scope.label ILIKE $5
             AND ($10::integer[] IS NULL OR scope.agent_id=ANY($10))
             AND (($6 AND NOT $8) OR NOT scope.archived)
             AND ($7 IS NULL OR CURRENT_TIMESTAMP - recent.created_at <= make_interval(days => $7))
             AND ($9::text IS NULL OR EXISTS (
               SELECT FROM participants WHERE room_id = scope.room_id AND value = $9
             ))
             AND (NOT $8 OR EXISTS (
               SELECT FROM public.messenger_messages message WHERE {CHAT_VISIBLE_MESSAGES} AND {UNREAD}
             ))
         )",
        memberships()
    );
    let offset = (filters.page - 1).saturating_mul(filters.page_size);
    let channel = include_str!("channel_enabled.sql");
    let entries: Vec<Entry> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "{scoped}, page AS (
           SELECT candidates.*,count(*) OVER () AS total FROM candidates
           ORDER BY COALESCE(last_activity, updated_at) DESC, room_id DESC OFFSET $11 LIMIT $12
         )
         SELECT scope.*,
                scope.connection_active AND (NOT scope.native OR {channel}) AS transport_active,
                CASE WHEN scope.archived THEN 0 ELSE (
                  SELECT count(*) FROM public.messenger_messages message
                  WHERE {CHAT_VISIBLE_MESSAGES} AND {UNREAD}
                ) END AS unread_count,
                (SELECT count(*) = 1 AND COALESCE(bool_and(i.agent_id = scope.agent_id), false)
                 FROM public.messenger_room_users m JOIN public.messenger_users i ON i.id = m.user_id
                 WHERE m.room_id = scope.room_id AND i.is_ai AND i.deleted_at IS NULL) AS expected_agent
         FROM page scope
         LEFT JOIN public.services s ON scope.native AND s.id=scope.service_id
         LEFT JOIN public.connection_params setting
            ON scope.native AND setting.connection_id=scope.connection_id AND setting.param_name='chat.channel_enabled'
         ORDER BY COALESCE(scope.last_activity, scope.updated_at) DESC, scope.room_id DESC"
    )))
    .bind(viewer)
    .bind(filters.agent)
    .bind(filters.global)
    .bind(filters.include_external && !filters.unread_only)
    .bind(&search)
    .bind(filters.include_archived)
    .bind(filters.recent_days)
    .bind(filters.unread_only)
    .bind(filters.participant)
    .bind(filters.context_agents)
    .bind(offset)
    .bind(filters.page_size)
    .fetch_all(&mut **db)
    .await?;
    let Some(first) = entries.first() else {
        // Only a page beyond the last can be empty with a nonzero count.
        let total = if offset == 0 { 0 } else {
            sqlx::query_scalar(sqlx::AssertSqlSafe(format!("{scoped} SELECT count(*) FROM candidates")))
            .bind(viewer)
            .bind(filters.agent)
            .bind(filters.global)
            .bind(filters.include_external && !filters.unread_only)
            .bind(&search)
            .bind(filters.include_archived)
            .bind(filters.recent_days)
            .bind(filters.unread_only)
            .bind(filters.participant)
            .bind(filters.context_agents)
            .fetch_one(&mut **db)
            .await?
        };
        return Ok(RoomPage {
            items: Vec::new(), total, page: filters.page, page_size: filters.page_size,
        });
    };
    let total = first.total;
    let memberships: Vec<_> = entries.iter().map(|entry| &entry.membership).collect();
    let mut previews = room_previews(db, &memberships).await?;
    let channels = enabled_channels(db).await?;
    let mut pending = if filters.agent.is_some() {
        HashMap::new()
    } else {
        questions::deadlines(
            db, actor,
            &memberships.iter().map(|m| m.room_id).collect::<Vec<_>>(),
            &memberships.iter().map(|m| m.identity_id).collect::<Vec<_>>(),
            &channels,
        ).await?
    };
    let candidates: Vec<_> = entries.iter()
        .filter(|entry| filters.agent.is_none() && entry.agent_owner != viewer
            && entry.membership.role == "owner" && entry.membership.source.is_none()
            && entry.transport_active)
        .map(|entry| entry.membership.agent_id)
        .collect();
    let dialogue: HashSet<_> = human_dialogue_subset(db, viewer, actor.role_id, &candidates)
        .await?.into_iter().collect();
    let mut items = Vec::with_capacity(entries.len());
    for entry in entries {
        let membership = entry.membership;
        let transport_active = entry.transport_active;
        let dialogue_allowed = entry.agent_owner == viewer || filters.agent.is_some()
            || dialogue.contains(&membership.agent_id);
        let activity = RoomActivity {
            transport_active,
            messenger_active: transport_active && membership.channel_active(&channels),
            expected_agent: entry.expected_agent,
            dialogue_allowed,
            unread_count: entry.unread_count,
        };
        let preview = previews.remove(&membership.room_id);
        let deadline = pending.remove(&membership.room_id);
        let mut room = Room::project(membership, activity, preview);
        room.set_question(deadline);
        items.push(room);
    }
    Ok(RoomPage {
        items,
        total,
        page: filters.page,
        page_size: filters.page_size,
    })
}
