//! Write direct native text rooms in the canonical Messenger journal.

use std::collections::HashSet;

use sqlx::{FromRow, Postgres, Transaction};
use uuid::Uuid;

use super::native_input::enabled_connections;
pub(crate) mod directory;

type Tx<'a> = Transaction<'a, Postgres>;

/// Resolve only a unique native direct room for the exact authorized owner.
pub(crate) async fn personal_room(
    db: &mut sqlx::PgConnection,
    service: i32,
    connection: i32,
    requester: i32,
) -> Result<Option<(Uuid, Uuid)>, sqlx::Error> {
    let rows = sqlx::query_as::<_, (Uuid, Uuid)>(
        "SELECT r.id,u.id FROM public.messenger_rooms r
         JOIN public.messenger_room_users m ON m.room_id=r.id AND m.role='owner'
         JOIN public.messenger_users u ON u.id=m.user_id AND u.service_id=$3 AND u.galaris_user_id=$2
           AND u.external_id='user:'||$2::integer::text AND NOT u.is_ai AND u.deleted_at IS NULL
         WHERE r.connection_id=$1 AND r.kind='direct' AND r.conversation_type='text'
           AND r.deleted_at IS NULL ORDER BY r.id LIMIT 2",
    )
    .bind(connection)
    .bind(requester)
    .bind(service)
    .fetch_all(db)
    .await?;
    Ok(match rows.as_slice() {
        [room] => Some(*room),
        _ => None,
    })
}

#[derive(FromRow)]
pub(crate) struct DirectConnection {
    connection_id: i32,
    service_id: i32,
    agent_id: i32,
    agent_name: String,
    agent_code: String,
}

/// Hold the existing native Chat connection before creating any identities.
/// A shared lock also serializes label allocation against Python, which takes
/// a no-key-update lock on these rows.
pub(crate) async fn lock_connection(
    db: &mut Tx<'_>,
    agent_id: i32,
) -> Result<Option<DirectConnection>, sqlx::Error> {
    let rows = sqlx::query_as::<_, DirectConnection>(
        "SELECT c.id AS connection_id, s.id AS service_id, a.id AS agent_id,
                concat_ws(' ', a.first_name, a.last_name) AS agent_name, a.code AS agent_code
         FROM public.connections c
         JOIN public.services s ON s.id = c.service_id AND s.code = 'chat'
         JOIN public.agents a ON a.id = c.agent_id AND a.deleted_at IS NULL
         WHERE a.id = $1 AND c.active ORDER BY c.id FOR SHARE OF c, s, a",
    )
    .bind(agent_id)
    .fetch_all(&mut **db)
    .await?;
    let accounts: Vec<_> = rows.iter().map(|row| (row.service_id, row.connection_id)).collect();
    let enabled = enabled_connections(db, &accounts).await?;
    let [(_, connection)] = enabled.as_slice() else {
        return Ok(None);
    };
    Ok(rows.into_iter().find(|row| row.connection_id == *connection))
}

impl DirectConnection {
    pub(crate) fn connection_id(&self) -> i32 {
        self.connection_id
    }

    pub(crate) fn service_id(&self) -> i32 {
        self.service_id
    }

    /// Create both canonical identities as needed and write the room with its
    /// exact participants. The caller has already authorized the dialogue.
    pub(crate) async fn create(
        &self,
        db: &mut Tx<'_>,
        requester: i32,
        label: Option<&str>,
        topic_id: Option<Uuid>,
        show_last_message: bool,
    ) -> Result<Option<Uuid>, sqlx::Error> {
        let human_name = sqlx::query_scalar::<_, String>(
            "SELECT coalesce(nullif(display_name, ''), email)
             FROM public.users WHERE id = $1 AND is_active FOR SHARE",
        )
        .bind(requester)
        .fetch_optional(&mut **db)
        .await?;
        let Some(human_name) = human_name else {
            return Ok(None);
        };
        let agent_name = self.agent_name.trim();
        let agent_name = if agent_name.is_empty() {
            &self.agent_code
        } else {
            agent_name
        };
        // Keep the journal's canonical actor order under concurrent writes.
        let agent = identity(
            db,
            self.service_id,
            agent_name,
            Identity::Agent(self.agent_id),
        )
        .await?;
        let Some(agent_identity) = agent else {
            return Ok(None);
        };
        let human = identity(db, self.service_id, &human_name, Identity::Human(requester)).await?;
        let Some(owner_identity) = human else {
            return Ok(None);
        };
        let (room_id, _) = insert(
            db,
            DirectRoom {
                connection_id: self.connection_id,
                agent_id: self.agent_id,
                requester,
                agent_identity,
                owner_identity,
                label: label.unwrap_or(agent_name),
                topic_id,
                show_last_message,
            },
        )
        .await?;
        Ok(Some(room_id))
    }
}

enum Identity {
    Agent(i32),
    Human(i32),
}

async fn identity(
    db: &mut Tx<'_>,
    service_id: i32,
    name: &str,
    identity: Identity,
) -> Result<Option<Uuid>, sqlx::Error> {
    let (external_id, agent_id, user_id) = match identity {
        Identity::Agent(id) => (format!("agent:{id}"), Some(id), None),
        Identity::Human(id) => (format!("user:{id}"), None, Some(id)),
    };
    let display_name: String = name.chars().take(500).collect();
    let display_name = display_name.trim();
    let display_name = if display_name.is_empty() {
        &external_id
    } else {
        display_name
    };
    // Chat membership reads may already hold the human while the room
    // creator has read the agent. Share unchanged identities with those
    // readers while still blocking edits. A concurrent insert can still
    // win the unique key, so reconcile it in the next statement.
    let ready = sqlx::query_scalar(
        "WITH known AS MATERIALIZED (
             SELECT id FROM public.messenger_users
             WHERE service_id=$2 AND external_id=$3 AND display_name=$4
               AND agent_id IS NOT DISTINCT FROM $5::integer
               AND galaris_user_id IS NOT DISTINCT FROM $6::integer
               AND is_ai=($5 IS NOT NULL) AND deleted_at IS NULL AND deleted_by IS NULL
             FOR SHARE
         ), inserted AS (
             INSERT INTO public.messenger_users
                 (id, service_id, external_id, display_name, agent_id, galaris_user_id, is_ai)
             SELECT $1, $2, $3, $4, $5, $6, $5 IS NOT NULL
             WHERE NOT EXISTS (SELECT FROM known)
             ON CONFLICT DO NOTHING RETURNING id
         )
         SELECT id FROM known UNION ALL SELECT id FROM inserted",
    )
    .bind(Uuid::new_v4())
    .bind(service_id)
    .bind(&external_id)
    .bind(display_name)
    .bind(agent_id)
    .bind(user_id)
    .fetch_optional(&mut **db)
    .await?;
    if ready.is_some() {
        return Ok(ready);
    }
    // Historical observations can have a canonical locator before their link
    // is filled. A locator already linked elsewhere must stay with its owner.
    sqlx::query_scalar(
        "UPDATE public.messenger_users i
         SET display_name = $3, agent_id = $4, galaris_user_id = $5,
             is_ai = $4::integer IS NOT NULL, deleted_at = NULL, deleted_by = NULL
         WHERE i.service_id = $1 AND i.external_id = $2
           AND (i.agent_id IS NULL OR i.agent_id = $4)
           AND (i.galaris_user_id IS NULL OR i.galaris_user_id = $5)
           AND ($4 IS NOT NULL OR NOT i.is_ai)
           AND NOT EXISTS (SELECT FROM public.messenger_users other
                           WHERE other.service_id = i.service_id AND other.id <> i.id
                             AND other.galaris_user_id = $5)
         RETURNING i.id",
    )
    .bind(service_id)
    .bind(&external_id)
    .bind(display_name)
    .bind(agent_id)
    .bind(user_id)
    .fetch_optional(&mut **db)
    .await
}

pub(super) struct DirectRoom<'a> {
    pub(super) connection_id: i32,
    pub(super) agent_id: i32,
    pub(super) requester: i32,
    pub(super) agent_identity: Uuid,
    pub(super) owner_identity: Uuid,
    pub(super) label: &'a str,
    pub(super) topic_id: Option<Uuid>,
    pub(super) show_last_message: bool,
}

/// Shared insertion for new rooms and history forks. Their caller already has
/// the source connection and identities locked.
pub(super) async fn insert(
    db: &mut Tx<'_>,
    room: DirectRoom<'_>,
) -> Result<(Uuid, String), sqlx::Error> {
    sqlx::query(
        "SELECT pg_advisory_xact_lock(hashtextextended(
             'galaris-chat-room-label:' || $1::integer::text || ':' || $2::integer::text, 0))",
    )
    .bind(room.connection_id)
    .bind(room.requester)
    .execute(&mut **db)
    .await?;
    let labels: HashSet<String> = sqlx::query_scalar(
        "SELECT coalesce(member.custom_label, r.label)
         FROM public.messenger_rooms r
         JOIN public.messenger_room_users member ON member.room_id = r.id
              AND member.user_id = $2 AND member.role = 'owner'
         WHERE r.connection_id = $1 AND r.kind = 'direct' AND r.conversation_type = 'text'
           AND r.deleted_at IS NULL",
    )
    .bind(room.connection_id)
    .bind(room.owner_identity)
    .fetch_all(&mut **db)
    .await?
    .into_iter()
    .collect();
    let room_id = Uuid::new_v4();
    let locator = format!("chat:direct:{}:{}:{room_id}", room.agent_id, room.requester);
    sqlx::query(
        "WITH created AS (
             INSERT INTO public.messenger_rooms (
                 id, connection_id, external_id, label, kind, conversation_type, topic_id, created_by, updated_by)
             VALUES ($1, $2, $3, $4, 'direct', 'text', $5, $6, $6)
             RETURNING id
         )
         INSERT INTO public.messenger_room_users (room_id, user_id, role, show_last_message)
         SELECT created.id, participant.* FROM created CROSS JOIN
             (VALUES ($7::uuid, 'member', true), ($8::uuid, 'owner', $9::boolean)) participant",
    )
    .bind(room_id)
    .bind(room.connection_id)
    .bind(&locator)
    .bind(next_label(room.label, &labels))
    .bind(room.topic_id)
    .bind(room.requester)
    .bind(room.agent_identity)
    .bind(room.owner_identity)
    .bind(room.show_last_message)
    .execute(&mut **db)
    .await?;
    Ok((room_id, locator))
}

pub(crate) fn next_label(base: &str, existing: &HashSet<String>) -> String {
    let label: String = base.trim().chars().take(500).collect();
    if !existing.contains(&label) {
        return label;
    }
    let (base, mut number) = label
        .strip_suffix(')')
        .and_then(|label| label.rsplit_once(" ("))
        .and_then(|(base, number)| number.parse::<u64>().ok().map(|number| (base, number)))
        .filter(|(base, number)| !base.is_empty() && (2..u64::MAX).contains(number))
        .map_or((label.as_str(), 2), |(base, number)| (base, number + 1));
    loop {
        let suffix = format!(" ({number})");
        let stem: String = base.chars().take(500 - suffix.len()).collect();
        let candidate = format!("{}{suffix}", stem.trim_end());
        if !existing.contains(&candidate) {
            return candidate;
        }
        number = number.checked_add(1).unwrap_or(2);
    }
}
