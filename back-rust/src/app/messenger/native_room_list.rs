//! List personal Chat rooms and counterparties from the canonical Messenger journal.

use std::collections::HashMap;

use serde::Serialize;
use sqlx::{FromRow, Postgres, Transaction};

use crate::app::agent::dialogue::lock_human_dialogue_for_role;

use super::{
    native_history::{
        Membership, PERSONAL_ROOM_COLUMNS, PERSONAL_ROOM_MEMBERSHIP, Room, RoomActivity,
        VISIBLE_SCOPED_MESSAGES, room_previews,
    },
    native_input::{channel_enabled, connection_channel_enabled},
};

type Tx<'a> = Transaction<'a, Postgres>;

pub(crate) struct RoomFilters<'a> {
    pub page: i64,
    pub page_size: i64,
    pub search: &'a str,
    pub include_archived: bool,
    pub recent_days: Option<i32>,
    pub unread_only: bool,
    pub participant: Option<&'a str>,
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
}

const UNREAD: &str = "message.counts_as_unread
    AND message.journal_position > COALESCE(scope.read_through_position, 0)
    AND message.sender_messenger_user_id IS DISTINCT FROM scope.identity_id";

const PARTICIPANTS: &str = "SELECT scope.room_id, 'agent:' || scope.agent_id::text AS value,
                                  scope.agent_name AS label
                           FROM memberships scope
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
                                AND peer.galaris_user_id IS DISTINCT FROM $1
                                AND peer.external_id <> 'user:' || $1::integer::text";

fn memberships() -> String {
    format!(
        "SELECT DISTINCT ON (r.id) {PERSONAL_ROOM_COLUMNS}, r.updated_at, a.user_id AS agent_owner
         {PERSONAL_ROOM_MEMBERSHIP}
         ORDER BY r.id, i.galaris_user_id NULLS LAST, i.id"
    )
}

#[derive(FromRow, Serialize)]
pub(crate) struct RoomParticipant {
    value: String,
    label: String,
}

/// Suggest participants independently of the visible room page, with the same
/// live membership as the exact room filter. Search is literal, not a pattern.
pub(crate) async fn list_participants(
    db: &mut Tx<'_>,
    viewer: i32,
    search: &str,
) -> Result<Vec<RoomParticipant>, sqlx::Error> {
    sqlx::query_as(&format!(
        "WITH memberships AS ({}), participants AS ({PARTICIPANTS})
         SELECT value, min(label) AS label FROM participants
         WHERE label <> '' AND strpos(lower(label), lower($2)) > 0
         GROUP BY value ORDER BY lower(min(label)), value LIMIT 50",
        memberships()
    ))
    .bind(viewer)
    .bind(search.trim())
    .fetch_all(&mut **db)
    .await
}

pub(crate) async fn list(
    db: &mut Tx<'_>,
    viewer: i32,
    role: Option<i32>,
    filters: RoomFilters<'_>,
) -> Result<RoomPage, sqlx::Error> {
    let search = format!("%{}%", filters.search.trim());
    // Pick the linked membership before applying any per-member preferences.
    // A compatible historical identity is used only if it has no linked user.
    let scoped = format!(
        "WITH memberships AS ({}), participants AS ({PARTICIPANTS}), candidates AS (
           SELECT scope.*, recent.created_at AS last_activity
           FROM memberships scope
           LEFT JOIN LATERAL (
             SELECT message.created_at FROM public.messenger_messages message
             WHERE $4::integer IS NOT NULL AND {VISIBLE_SCOPED_MESSAGES}
             ORDER BY message.created_at DESC, message.id DESC LIMIT 1
           ) recent ON true
           WHERE scope.label ILIKE $2
             AND (($3 AND NOT $5) OR NOT scope.archived)
             AND ($4 IS NULL OR recent.created_at >= CURRENT_TIMESTAMP - make_interval(days => $4))
             AND ($6::text IS NULL OR EXISTS (
               SELECT FROM participants WHERE room_id = scope.room_id AND value = $6
             ))
             AND (NOT $5 OR EXISTS (
               SELECT FROM public.messenger_messages message WHERE {VISIBLE_SCOPED_MESSAGES} AND {UNREAD}
             ))
         )",
        memberships()
    );
    let total = sqlx::query_scalar(&format!("{scoped} SELECT count(*) FROM candidates"))
        .bind(viewer)
        .bind(&search)
        .bind(filters.include_archived)
        .bind(filters.recent_days)
        .bind(filters.unread_only)
        .bind(filters.participant)
        .fetch_one(&mut **db)
        .await?;
    let offset = (filters.page - 1).saturating_mul(filters.page_size);
    let entries: Vec<Entry> = sqlx::query_as(&format!(
        "{scoped}, page AS (
           SELECT * FROM candidates
           ORDER BY COALESCE(last_activity, updated_at) DESC, room_id DESC OFFSET $7 LIMIT $8
         )
         SELECT scope.*,
                CASE WHEN scope.archived THEN 0 ELSE (
                  SELECT count(*) FROM public.messenger_messages message
                  WHERE {VISIBLE_SCOPED_MESSAGES} AND {UNREAD}
                ) END AS unread_count,
                (SELECT count(*) = 1 AND COALESCE(bool_and(i.agent_id = scope.agent_id), false)
                 FROM public.messenger_room_users m JOIN public.messenger_users i ON i.id = m.user_id
                 WHERE m.room_id = scope.room_id AND i.is_ai AND i.deleted_at IS NULL) AS expected_agent
         FROM page scope ORDER BY COALESCE(scope.last_activity, scope.updated_at) DESC, scope.room_id DESC"
    ))
    .bind(viewer)
    .bind(&search)
    .bind(filters.include_archived)
    .bind(filters.recent_days)
    .bind(filters.unread_only)
    .bind(filters.participant)
    .bind(offset)
    .bind(filters.page_size)
    .fetch_all(&mut **db)
    .await?;
    let memberships: Vec<_> = entries.iter().map(|entry| &entry.membership).collect();
    let mut previews = room_previews(db, &memberships).await?;
    let chat_enabled = !entries.is_empty() && channel_enabled(db).await?;
    let mut transport = HashMap::new();
    let mut dialogue = HashMap::new();
    let mut items = Vec::with_capacity(entries.len());
    for entry in entries {
        let membership = entry.membership;
        let transport_active = if !membership.connection_active {
            false
        } else if let Some(&active) = transport.get(&membership.connection_id) {
            active
        } else {
            let active =
                connection_channel_enabled(db, membership.service_id, membership.connection_id)
                    .await?;
            transport.insert(membership.connection_id, active);
            active
        };
        let dialogue_allowed = if membership.kind != "direct"
            || membership.role != "owner"
            || !entry.expected_agent
            || !transport_active
        {
            false
        } else if entry.agent_owner == viewer {
            true
        } else if let Some(&allowed) = dialogue.get(&membership.agent_id) {
            allowed
        } else {
            let allowed = lock_human_dialogue_for_role(db, membership.agent_id, viewer, role).await?;
            dialogue.insert(membership.agent_id, allowed);
            allowed
        };
        let activity = RoomActivity {
            transport_active,
            messenger_active: transport_active && chat_enabled,
            expected_agent: entry.expected_agent,
            dialogue_allowed,
            unread_count: entry.unread_count,
        };
        let preview = previews.remove(&membership.room_id);
        items.push(Room::project(membership, activity, preview));
    }
    Ok(RoomPage {
        items,
        total,
        page: filters.page,
        page_size: filters.page_size,
    })
}
