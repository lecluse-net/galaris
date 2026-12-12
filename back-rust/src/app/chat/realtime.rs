//! Live Chat uses canonical Messenger membership and the active role.

use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

use crate::{
    app::agent::dialogue::lock_human_dialogue_for_role,
    core::{
        authorize,
        user::Actor,
        websocket::{EventPolicy, RoomPolicy},
    },
};

const ACCESS: &[&str] = &["CHAT_ACCESS"];

pub(crate) const ROOM: RoomPolicy = RoomPolicy {
    kind: "ChatRoom",
    subject: "chat",
    privileges: ACCESS,
    allow: room_access,
    displayed_only: false,
    joined_only: false,
    joined_actions: &["activity", "runtime"],
};

pub(crate) const EVENTS: EventPolicy = EventPolicy {
    subject: "chat",
    privileges: ACCESS,
    allow: event_access,
    explicit_subscription: &["personal_message", "scope_changed"],
};

fn room_access<'a>(
    pool: &'a PgPool,
    actor: &'a Actor,
    resource: &'a str,
) -> BoxFuture<'a, Result<bool, sqlx::Error>> {
    Box::pin(async move {
        let Ok(room) = Uuid::parse_str(resource) else {
            return Ok(false);
        };
        Ok(audience(pool, actor, room, true, false).await?.is_some())
    })
}

/// Some Chat events reach impersonating managers, but personal notifications
/// never do. A personal member cannot fall back to impersonation if its
/// dialogue authority has since been removed.
async fn audience(
    pool: &PgPool,
    actor: &Actor,
    room: Uuid,
    voice: bool,
    personal_only: bool,
) -> Result<Option<bool>, sqlx::Error> {
    let mut db = pool.begin().await?;
    let user = actor.user.id;
    if voice && authorize::check_any_in(&mut *db, actor, &["CHAT_CALL"]).await?
        && sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM public.messenger_rooms r
              JOIN public.connections c ON c.id=r.connection_id
              JOIN public.services s ON s.id=c.service_id AND s.code='chat'
              JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
              JOIN public.messenger_room_users m ON m.room_id=r.id AND m.role='owner'
              JOIN public.messenger_users i ON i.id=m.user_id AND i.service_id=s.id AND i.deleted_at IS NULL
              WHERE r.id=$1 AND r.kind='direct' AND r.deleted_at IS NULL AND NOT i.is_ai
              AND i.external_id='user:' || $2::integer::text
              AND (i.galaris_user_id IS NULL OR i.galaris_user_id=$2))",
        ).bind(room).bind(user).fetch_one(&mut *db).await?
    {
        return Ok(Some(true));
    }

    let agent = sqlx::query_scalar::<_, i32>(
        "SELECT c.agent_id FROM public.messenger_rooms r
         JOIN public.connections c ON c.id=r.connection_id
         JOIN public.services s ON s.id=c.service_id
         JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
         JOIN public.messenger_room_users m ON m.room_id=r.id
         JOIN public.messenger_users i ON i.id=m.user_id AND i.service_id=s.id AND i.deleted_at IS NULL
         WHERE r.id=$1 AND r.conversation_type='text' AND r.deleted_at IS NULL AND NOT i.is_ai
           AND (i.galaris_user_id=$2 OR (s.code='chat' AND i.galaris_user_id IS NULL
                AND i.external_id='user:' || $2::integer::text)) LIMIT 1",
    ).bind(room).bind(user).fetch_optional(&mut *db).await?;
    if let Some(agent) = agent {
        return Ok(
            lock_human_dialogue_for_role(&mut db, agent, user, actor.role_id)
                .await?
                .then_some(true),
        );
    }
    if personal_only || !authorize::check_any_in(&mut *db, actor, &["CHAT_IMPERSONATE"]).await? {
        return Ok(None);
    }
    let global = authorize::check_any_in(&mut *db, actor, &["AGENT_MANAGE_ALL"]).await?;
    let scoped = sqlx::query_scalar::<_, bool>(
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
    .fetch_one(&mut *db)
    .await?;
    Ok(scoped.then_some(false))
}

fn event_access<'a>(
    pool: &'a PgPool,
    actor: &'a Actor,
    action: &'a str,
    resource: Option<&'a str>,
    data: &'a Value,
) -> BoxFuture<'a, Result<Option<Value>, sqlx::Error>> {
    Box::pin(async move {
        if action == "scope_changed" {
            return Ok((resource.is_none()
                && data.get("user_id").and_then(Value::as_i64) == Some(actor.user.id.into()))
            .then(|| json!({})));
        }
        let Some(room) = data
            .get("room_id")
            .and_then(Value::as_str)
            .and_then(|id| Uuid::parse_str(id).ok())
        else {
            return Ok(None);
        };
        if resource.and_then(|id| Uuid::parse_str(id).ok()) != Some(room) {
            return Ok(None);
        }
        let Some(personal) = audience(
            pool,
            actor,
            room,
            matches!(action, "call" | "voice_transcription"),
            action == "personal_message",
        )
        .await?
        else {
            return Ok(None);
        };
        match action {
            "message" | "personal_message" => {
                let Some(message) = data
                    .get("message_id")
                    .and_then(Value::as_str)
                    .and_then(|id| Uuid::parse_str(id).ok())
                else {
                    return Ok(None);
                };
                let is_new = data
                    .get("is_new")
                    .and_then(Value::as_bool)
                    .unwrap_or_default();
                let belongs = sqlx::query_scalar::<_, bool>(
                    "SELECT EXISTS(SELECT FROM public.messenger_messages WHERE id=$1
                     AND messenger_room_id=$2 AND (NOT $3 OR deleted_at IS NULL))",
                )
                .bind(message)
                .bind(room)
                .bind(is_new)
                .fetch_one(pool)
                .await?;
                Ok(belongs.then(|| json!({"room_id":room, "message_id":message, "is_new":is_new, "personal_room":personal})))
            }
            "repository_show" if personal => Box::pin(crate::app::code::presentation::event(
                pool, room, actor.user.id, actor.role_id, data,
            )).await,
            "document_show" if personal && data["requester"] == actor.user.id => {
                let Some(document) = data["document_id"]
                    .as_str()
                    .and_then(|s| Uuid::parse_str(s).ok())
                else {
                    return Ok(None);
                };
                let mut db = pool.begin().await?;
                let Ok(Some(target)) =
                    crate::app::messenger::native_input::text_target(&mut db, room, actor.user.id)
                        .await
                else {
                    return Ok(None);
                };
                if data["agent"] != target.agent_id
                    || target.topic_id.is_some()
                    || !crate::app::messenger::native_input::channel_enabled(&mut db).await?
                    || !crate::app::messenger::native_input::target_enabled(&mut db, &target)
                        .await?
                {
                    return Ok(None);
                }
                use crate::app::services::native_capabilities as caps;
                let Ok((_, connection, scope)) =
                    caps::document_access(&mut db, target.agent_id, &caps::DOCUMENT_SHOW).await
                else {
                    return Ok(None);
                };
                if data["connection"] != connection
                    || data["scope"] != scope
                    || !crate::app::document::may_display(
                        &mut db,
                        actor.user.id,
                        actor.role_id,
                        target.agent_id,
                        document,
                        &scope,
                    )
                    .await?
                {
                    return Ok(None);
                }
                Ok(Some(json!({"room_id":room,"document_id":document})))
            }
            "deep" => Ok(Some(json!({"room_id":room}))),
            "activity" => {
                let Some(round) = data
                    .get("round_id")
                    .and_then(Value::as_str)
                    .and_then(|id| Uuid::parse_str(id).ok())
                else {
                    return Ok(None);
                };
                let belongs = sqlx::query_scalar::<_, bool>(
                    "SELECT EXISTS(SELECT FROM public.conversation_rounds WHERE id=$1 AND room_id=$2)",
                ).bind(round).bind(room).fetch_one(pool).await?;
                Ok(belongs.then(|| json!({"room_id":room, "round_id":round})))
            }
            _ => Ok(None),
        }
    })
}
