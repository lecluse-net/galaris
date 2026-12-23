//! Live Chat uses canonical Messenger membership and the active role.

use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

use crate::{
    app::{
        agent::dialogue::lock_human_dialogue_for_role,
        conversation::activity,
        messenger::native_history,
    },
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
    explicit_subscription: &["personal_message", "personal_activity", "scope_changed"],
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
    let voice = voice && authorize::check_any_in(&mut *db, actor, &["CHAT_CALL"]).await?;
    if let Some((agent, direct_call)) =
        native_history::personal_room_agent(&mut db, room, user, voice).await?
    {
        let allowed = direct_call
            || lock_human_dialogue_for_role(&mut db, agent, user, actor.role_id).await?;
        return Ok(allowed.then_some(true));
    }
    if personal_only {
        return Ok(None);
    }
    let grants = authorize::granted_codes_in(
        &mut *db, actor, &["CHAT_IMPERSONATE", "AGENT_MANAGE_ALL"],
    )
    .await?;
    if !grants.contains("CHAT_IMPERSONATE") {
        return Ok(None);
    }
    let global = grants.contains("AGENT_MANAGE_ALL");
    Ok(native_history::managed_room(&mut db, room, user, global).await?.then_some(false))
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
            matches!(action, "personal_message" | "personal_activity"),
        )
        .await?
        else {
            return Ok(None);
        };
        match action {
            "call" | "voice_transcription" if personal => {
                if !authorize::check_any(pool, actor, &["CHAT_CALL"]).await? { return Ok(None); }
                if data["status"] == "ringing" && data["user_id"] != actor.user.id { return Ok(None); }
                Ok(Some(data.clone()))
            }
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
                let belongs = native_history::message_in_room(pool, message, room, is_new).await?;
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
            "activity" | "personal_activity" => {
                let Some(round) = data
                    .get("round_id")
                    .and_then(Value::as_str)
                    .and_then(|id| Uuid::parse_str(id).ok())
                else {
                    return Ok(None);
                };
                let belongs = activity::round_in_room(pool, round, room).await?;
                Ok(belongs.then(|| {
                    if action == "personal_activity" {
                        json!({"room_id":room})
                    } else {
                        json!({"room_id":room, "round_id":round})
                    }
                }))
            }
            _ => Ok(None),
        }
    })
}
