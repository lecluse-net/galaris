//! Shared Chat projection for personal histories and authorized agent views.
use super::*;
use crate::{
    app::{agent::dialogue::human_dialogue_subset, connection::messenger_account::matches_protocol},
    core::{params, user::Actor},
};

pub(in crate::app::messenger) const CHAT_MEMBERSHIP: &str =
    "FROM public.messenger_rooms r
     JOIN public.connections c ON c.id=r.connection_id
     JOIN public.services s ON s.id=c.service_id
     JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
     JOIN public.messenger_room_users m ON m.room_id=r.id
     JOIN public.messenger_users i ON i.id=m.user_id AND i.service_id=s.id AND i.deleted_at IS NULL
     WHERE r.conversation_type='text' AND r.deleted_at IS NULL AND (
       ($2::integer IS NULL AND NOT i.is_ai AND (i.galaris_user_id=$1 OR
           (s.code='chat' AND i.galaris_user_id IS NULL AND i.external_id='user:'||$1::integer::text)))
       OR ($2 IS NOT NULL AND i.is_ai AND i.agent_id=$2)
     )";

/// Resolve a personal event audience before considering a managed view. The
/// caller supplies the current CHAT_CALL grant for voice events only. Voice
/// requires a direct Chat owner, including the historical unlinked identity.
pub(crate) async fn personal_room_agent(
    db: &mut sqlx::PgConnection,
    room: Uuid,
    user: i32,
    voice: bool,
) -> Result<Option<(i32, bool)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT c.agent_id,
                ($3 AND s.code='chat' AND r.kind='direct' AND m.role='owner'
                    AND i.external_id='user:' || $2::integer::text) AS voice
         FROM public.messenger_rooms r
         JOIN public.connections c ON c.id=r.connection_id
         JOIN public.services s ON s.id=c.service_id
         JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
         JOIN public.messenger_room_users m ON m.room_id=r.id
         JOIN public.messenger_users i ON i.id=m.user_id AND i.service_id=s.id AND i.deleted_at IS NULL
         WHERE r.id=$1 AND r.deleted_at IS NULL AND NOT i.is_ai
           AND (i.galaris_user_id=$2 OR (s.code='chat' AND i.galaris_user_id IS NULL
                AND i.external_id='user:' || $2::integer::text))
           AND (r.conversation_type='text' OR ($3 AND s.code='chat' AND r.kind='direct'
                AND m.role='owner' AND i.external_id='user:' || $2::integer::text))
         ORDER BY voice DESC LIMIT 1",
    )
    .bind(room)
    .bind(user)
    .bind(voice)
    .fetch_optional(db)
    .await
}

pub(crate) async fn managed_room(
    db: &mut sqlx::PgConnection,
    room: Uuid,
    user: i32,
    global: bool,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM public.messenger_rooms r
         JOIN public.messenger_room_users m ON m.room_id=r.id
         JOIN public.messenger_users i ON i.id=m.user_id AND i.is_ai AND i.deleted_at IS NULL
         JOIN public.agents a ON a.id=i.agent_id AND a.deleted_at IS NULL
         WHERE r.id=$1 AND r.conversation_type='text' AND r.deleted_at IS NULL
           AND ($3 OR a.user_id=$2))",
    )
    .bind(room)
    .bind(user)
    .bind(global)
    .fetch_one(db)
    .await
}

/// Keep the manager's link to the source fixed through a journal import.
/// A privileged importer supplies None after its own global authorization.
pub(crate) async fn lock_managed_message(
    db: &mut sqlx::PgConnection,
    message: Uuid,
    manager: Option<i32>,
) -> Result<bool, sqlx::Error> {
    Ok(sqlx::query(
        "SELECT m.id FROM public.messenger_messages m
         JOIN public.connections c ON c.id=m.connection_id JOIN public.agents a ON a.id=c.agent_id
         WHERE m.id=$1 AND m.deleted_at IS NULL AND a.deleted_at IS NULL
           AND ($2::integer IS NULL OR a.user_id=$2) FOR SHARE OF m,c,a",
    )
    .bind(message)
    .bind(manager)
    .fetch_optional(db)
    .await?
    .is_some())
}

/// A live call cannot reuse an old room binding after a transport change.
pub(crate) async fn room_binding(
    db: &mut sqlx::PgConnection,
    room: Uuid,
    connection: i32,
    external: &str,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM public.messenger_rooms WHERE id=$1
           AND connection_id=$2 AND external_id=$3 AND deleted_at IS NULL)",
    )
    .bind(room)
    .bind(connection)
    .bind(external)
    .fetch_one(db)
    .await
}

/// A deletion can refresh an existing message but cannot announce a new one.
pub(crate) async fn message_in_room(
    pool: &sqlx::PgPool,
    message: Uuid,
    room: Uuid,
    is_new: bool,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM public.messenger_messages WHERE id=$1
            AND messenger_room_id=$2 AND (NOT $3 OR deleted_at IS NULL))",
    )
    .bind(message)
    .bind(room)
    .bind(is_new)
    .fetch_one(pool)
    .await
}

/// Callers authorize the managed agent before selecting its membership.
/// Personal writes always pass None, even from a managed view.
pub(crate) async fn chat_membership(
    db: &mut Tx<'_>,
    room: Uuid,
    viewer: i32,
    agent: Option<i32>,
) -> Result<Option<Membership>, sqlx::Error> {
    select_membership(db, room, viewer, agent, true).await
}

/// Personal history reads the room and journal from one repeatable-read
/// snapshot. Pin every grant and membership, but do not wait for a native
/// tool's exclusive room lock. Keep the room lock for bridge imports.
pub(crate) async fn message_membership(
    db: &mut Tx<'_>,
    room: Uuid,
    viewer: i32,
) -> Result<Option<Membership>, sqlx::Error> {
    select_membership(db, room, viewer, None, false).await
}

async fn select_membership(
    db: &mut Tx<'_>,
    room: Uuid,
    viewer: i32,
    agent: Option<i32>,
    lock_room: bool,
) -> Result<Option<Membership>, sqlx::Error> {
    let (guard, lock) = if lock_room {
        ("", "FOR SHARE OF r,c,s,a,m,i")
    } else {
        (
            "AND (s.code='chat' OR EXISTS (
                 SELECT FROM public.messenger_rooms bridge WHERE bridge.id=r.id FOR SHARE OF bridge
             ))",
            "FOR SHARE OF c,s,a,m,i",
        )
    };
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {PERSONAL_ROOM_COLUMNS} {CHAT_MEMBERSHIP} AND r.id=$3 {guard}
         ORDER BY i.galaris_user_id NULLS LAST, i.id LIMIT 1
         {lock}"
    )))
    .bind(viewer)
    .bind(agent)
    .bind(room)
    .fetch_optional(&mut **db)
    .await
}

pub(in crate::app::messenger) async fn enabled_channels(
    db: &mut Tx<'_>,
) -> Result<Vec<String>, sqlx::Error> {
    let configured = params::stored_value_in(&mut **db, super::super::catalogue::CHANNELS).await?;
    Ok(questions::enabled_channels(configured.as_deref()))
}

pub(crate) async fn chat_room(
    db: &mut Tx<'_>,
    membership: Membership,
    dialogue_allowed: bool,
    actor: &Actor,
) -> Result<Room, sqlx::Error> {
    let channels = room_channels(db, &membership).await?;
    let pending = if membership.agent_view {
        None
    } else {
        questions::deadlines(db, actor, &[membership.room_id], &[membership.identity_id], &channels)
            .await?
            .remove(&membership.room_id)
    };
    let mut room = project_room(db, membership, dialogue_allowed, &channels).await?;
    room.set_question(pending);
    if room
        .members
        .iter()
        .any(|m| m.agent_id.is_some_and(|id| id != room.agent_id))
    {
        let candidates: Vec<_> = room.members.iter().filter_map(|m| m.agent_id).collect();
        let agents: std::collections::HashSet<_> =
            human_dialogue_subset(db, actor.user.id, actor.role_id, &candidates)
                .await?.into_iter().collect();
        room.members.retain(|m| m.agent_id.is_none_or(|id| agents.contains(&id)));
    }
    Ok(room)
}

impl Room {
    pub(in crate::app::messenger) fn set_question(
        &mut self,
        pending: Option<Option<DateTime<Utc>>>,
    ) {
        self.pending_question_without_deadline = pending == Some(None);
        self.pending_question_until = pending.flatten();
    }

    pub(in crate::app::messenger) fn provider_key(&self) -> Option<(i32, Uuid, String)> {
        (self.connection_active
            && !self.archived
            && self
                .source
                .as_deref()
                .is_some_and(|kind| crate::modules::ROOM_PROTOCOL.is_some_and(|p| matches_protocol(kind, p))))
        .then(|| (self.connection_id, self.id, self.external_id.clone()))
    }

    pub(in crate::app::messenger) fn refresh_unread(&mut self, count: i64) {
        self.unread_count = self.unread_count.max(count);
    }
}

impl Membership {
    pub(in crate::app::messenger) fn channel_active(&self, channels: &[String]) -> bool {
        let source = self.source.as_deref().unwrap_or("internal");
        channels.iter().any(|kind| matches_protocol(source, kind))
    }

    pub(super) fn channel_label(&self) -> Option<&'static str> {
        let source = self.source.as_deref().unwrap_or("internal");
        crate::app::messenger::bridge_protocols()
            .find(|(kind, _)| matches_protocol(source, kind))
            .map(|(_, label)| label)
    }
}
