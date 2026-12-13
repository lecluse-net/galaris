//! Shared Chat projection for personal histories and authorized agent views.
use super::*;
use crate::{
    app::{agent::dialogue::human_dialogue_scope, connection::messenger_account::matches_protocol},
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

/// Callers authorize the managed agent before selecting its membership.
/// Personal writes always pass None, even from a managed view.
pub(crate) async fn chat_membership(
    db: &mut Tx<'_>,
    room: Uuid,
    viewer: i32,
    agent: Option<i32>,
) -> Result<Option<Membership>, sqlx::Error> {
    sqlx::query_as(&format!(
        "SELECT {PERSONAL_ROOM_COLUMNS} {CHAT_MEMBERSHIP} AND r.id=$3
         ORDER BY i.galaris_user_id NULLS LAST, i.id LIMIT 1
         FOR SHARE OF r,c,s,a,m,i"
    ))
    .bind(viewer)
    .bind(agent)
    .bind(room)
    .fetch_optional(&mut **db)
    .await
}

pub(in crate::app::messenger) async fn enabled_channels(
    db: &mut Tx<'_>,
) -> Result<Vec<String>, sqlx::Error> {
    let configured = params::stored_value_in(&mut **db, "MESSENGER_ENABLED_CHANNELS").await?;
    Ok(questions::enabled_channels(configured.as_deref()))
}

pub(crate) async fn chat_room(
    db: &mut Tx<'_>,
    membership: Membership,
    dialogue_allowed: bool,
    actor: &Actor,
) -> Result<Room, sqlx::Error> {
    let pending = if membership.agent_view {
        None
    } else {
        questions::deadlines(db, actor, &[membership.room_id], &[membership.identity_id])
            .await?
            .remove(&membership.room_id)
    };
    let mut room = room(db, membership, dialogue_allowed).await?;
    room.set_question(pending);
    if room
        .members
        .iter()
        .any(|m| m.agent_id.is_some_and(|id| id != room.agent_id))
    {
        let agents = human_dialogue_scope(db, actor.user.id, actor.role_id).await?;
        room.members
            .retain(|m| m.agent_id.is_none_or(|id| agents.contains(&id)));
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
                .is_some_and(|kind| matches_protocol(kind, "nextcloud_talk")))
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
        use std::sync::LazyLock;
        static BRIDGES: LazyLock<Vec<(&str, &str)>> =
            LazyLock::new(crate::app::messenger::bridge_protocols);
        let source = self.source.as_deref().unwrap_or("internal");
        BRIDGES
            .iter()
            .find(|(kind, _)| matches_protocol(source, kind))
            .map(|(_, label)| *label)
    }
}
