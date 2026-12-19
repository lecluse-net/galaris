//! Commit a cursor-ordered external observation to the canonical inbox.
//!
//! The transport authenticates the event, resolves its exact account, and
//! decides which events to ignore. This port cannot authorize a dispatch.

use std::{error::Error, fmt};

use chrono::{DateTime, Utc};
use serde_json::{Map, Value, json};
use sqlx::{Acquire, Postgres, Transaction};
use uuid::Uuid;

use crate::app::connection::messenger_account::matches_protocol;

pub(crate) mod input;
pub(crate) mod matrix;
pub(crate) mod push;

type Tx<'a> = Transaction<'a, Postgres>;

#[derive(Clone, Copy)]
pub(crate) struct Scope {
    pub connection_id: i32,
    pub service_id: i32,
    pub agent_id: i32,
    pub protocol: &'static str,
}

#[derive(Clone, Copy)]
pub(crate) enum RoomKind {
    Direct,
    Group,
}

impl RoomKind {
    fn code(self) -> &'static str {
        match self {
            Self::Direct => "direct",
            Self::Group => "group",
        }
    }
}

pub(crate) struct ObservedText<'a> {
    pub remote_id: &'a str,
    pub room_id: &'a str,
    pub room_label: &'a str,
    pub room_kind: RoomKind,
    pub sender_id: &'a str,
    pub sender_label: &'a str,
    pub sender_profile: &'a Value,
    pub recipient_id: &'a str,
    pub recipient_label: &'a str,
    pub text: &'a str,
    pub reply_to: Option<&'a str>,
    pub observed_at: DateTime<Utc>,
}

pub(crate) struct Receipt {
    pub cursor: i64,
    pub message: Option<Uuid>,
    pub inserted: bool,
}

#[derive(Debug)]
pub(crate) enum IngressError {
    Revoked,
    CursorMoved(Option<i64>),
    Invalid,
    Storage(sqlx::Error),
}

impl fmt::Display for IngressError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(match self {
            Self::Revoked => "The Messenger account is no longer authorized for this protocol.",
            Self::CursorMoved(_) => "The Messenger polling cursor changed.",
            Self::Invalid => "The Messenger observation or stored cursor is invalid.",
            Self::Storage(_) => "The Messenger journal could not be updated.",
        })
    }
}

impl Error for IngressError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Storage(error) => Some(error),
            _ => None,
        }
    }
}

impl From<sqlx::Error> for IngressError {
    fn from(error: sqlx::Error) -> Self {
        Self::Storage(error)
    }
}

/// Check the exact account after the network wait and hold live authority
/// through commit. The connection row also serializes Rust pollers of one
/// account. The caller must commit before using any cursor returned here.
pub(crate) async fn lock_scope(db: &mut Tx<'_>, scope: Scope) -> Result<(), IngressError> {
    if !matches!(
        scope.protocol,
        "telegram" | "matrix" | "nextcloud_talk" | "one_bot" | "whatsapp"
    ) {
        return Err(IngressError::Revoked);
    }
    let channels = sqlx::query_scalar::<_, Option<String>>(
        "SELECT value FROM public.params WHERE name='MESSENGER_ENABLED_CHANNELS' FOR SHARE",
    )
    .fetch_optional(&mut **db)
    .await?
    .flatten()
    .and_then(|raw| serde_json::from_str::<Vec<Value>>(&raw).ok())
    .unwrap_or_default();
    if !channels.iter().any(|entry| entry.as_str() == Some(scope.protocol)) {
        return Err(IngressError::Revoked);
    }
    let configured = sqlx::query_scalar::<_, Option<String>>(
        "SELECT service.messenger_config->>'service'
         FROM public.connections connection
         JOIN public.services service ON service.id=connection.service_id
         JOIN public.agents agent ON agent.id=connection.agent_id AND agent.deleted_at IS NULL
         WHERE connection.id=$1 AND service.id=$2 AND agent.id=$3 AND connection.active
         FOR NO KEY UPDATE OF connection FOR SHARE OF service, agent",
    )
    .bind(scope.connection_id)
    .bind(scope.service_id)
    .bind(scope.agent_id)
    .fetch_optional(&mut **db)
    .await?
    .flatten();
    if configured.as_deref().is_none_or(|value| !matches_protocol(value, scope.protocol)) {
        return Err(IngressError::Revoked);
    }
    Ok(())
}

pub(crate) async fn fetch_cursor(db: &mut Tx<'_>, scope: Scope) -> Result<Option<i64>, IngressError> {
    lock_scope(db, scope).await?;
    let state = listener_state(db, scope).await?;
    require_bound_recipient(scope, &state, None)?;
    parse_cursor(state.cursor.as_deref())
}

#[derive(Default, sqlx::FromRow)]
struct ListenerState {
    cursor: Option<String>,
    telegram_bot: Option<String>,
}

async fn listener_state(db: &mut Tx<'_>, scope: Scope) -> Result<ListenerState, sqlx::Error> {
    Ok(sqlx::query_as(
        "SELECT coalesce(protocol_cursors->>$2, CASE WHEN platform=$2 THEN cursor END) AS cursor,
                protocol_cursors->>'telegram_bot' AS telegram_bot
         FROM public.messenger_listener_state WHERE connection_id=$1 FOR UPDATE",
    )
    .bind(scope.connection_id)
    .bind(scope.protocol)
    .fetch_optional(&mut **db)
    .await?
    .unwrap_or_default())
}

/// Bind a verified getMe identity to its numeric polling cursor. A credential
/// rotation for the same bot does not change the binding. A different bot, or
/// a legacy unbound offset, must not be sent any acknowledgement.
pub(crate) async fn bind_polling_identity(
    db: &mut Tx<'_>,
    scope: Scope,
    bot_id: &str,
) -> Result<(), IngressError> {
    if scope.protocol != "telegram"
        || !bot_id.parse::<i64>().is_ok_and(|id| id > 0 && id.to_string() == bot_id)
    {
        return Err(IngressError::Invalid);
    }
    lock_scope(db, scope).await?;
    let state = listener_state(db, scope).await?;
    if let Some(bound) = state.telegram_bot.as_deref() {
        return if bound == bot_id { Ok(()) } else { Err(IngressError::Revoked) };
    }
    if state.cursor.is_some() {
        return Err(IngressError::Revoked);
    }
    let bound = sqlx::query_scalar::<_, i32>(
        "INSERT INTO public.messenger_listener_state AS state
            (connection_id,platform,protocol_cursors)
         VALUES($1,'telegram',jsonb_build_object('telegram_bot',$2::text))
         ON CONFLICT(connection_id) DO UPDATE SET
            protocol_cursors=state.protocol_cursors || excluded.protocol_cursors
         WHERE NOT (state.protocol_cursors ? 'telegram_bot')
           AND coalesce(state.protocol_cursors->>'telegram',
                        CASE WHEN state.platform='telegram' THEN state.cursor END) IS NULL
         RETURNING connection_id",
    )
    .bind(scope.connection_id)
    .bind(bot_id)
    .fetch_optional(&mut **db)
    .await?;
    bound.map(|_| ()).ok_or(IngressError::Revoked)
}

fn require_bound_recipient(
    scope: Scope,
    state: &ListenerState,
    recipient: Option<&str>,
) -> Result<(), IngressError> {
    if scope.protocol == "telegram"
        && state
            .telegram_bot
            .as_deref()
            .is_none_or(|bound| recipient.is_some_and(|recipient| recipient != bound))
    {
        return Err(IngressError::Revoked);
    }
    Ok(())
}

fn parse_cursor(raw: Option<&str>) -> Result<Option<i64>, IngressError> {
    raw.map(|value| {
        value
            .parse::<i64>()
            .ok()
            .filter(|value| *value >= 0)
            .ok_or(IngressError::Invalid)
    })
    .transpose()
}

/// Text-only fixture for consumers that seed a polling observation.
#[cfg(test)]
pub(crate) async fn record(
    db: &mut Tx<'_>,
    scope: Scope,
    expected_offset: Option<i64>,
    next_offset: i64,
    input: Option<ObservedText<'_>>,
) -> Result<Receipt, IngressError> {
    let input = input.map(|text| (text, &[][..]));
    record_poll(db, scope, expected_offset, next_offset, input).await
}

/// A heard message remains `received`, not admitted. No Work, round, push or
/// transport action is scheduled here. For an explicitly filtered update the
/// transport may pass `None` to acknowledge it without creating a message.
pub(crate) async fn record_poll(
    db: &mut Tx<'_>,
    scope: Scope,
    expected_offset: Option<i64>,
    next_offset: i64,
    input: Option<(ObservedText<'_>, &[push::ReceivedFile])>,
) -> Result<Receipt, IngressError> {
    if next_offset <= 0 {
        return Err(IngressError::Invalid);
    }
    lock_scope(db, scope).await?;
    let mut write = db.begin().await?;
    let state = listener_state(&mut write, scope).await?;
    require_bound_recipient(
        scope,
        &state,
        input.as_ref().map(|(message, _)| message.recipient_id),
    )?;
    let prior = state.cursor;
    let current = parse_cursor(prior.as_deref())?;
    if current != expected_offset {
        return Err(IngressError::CursorMoved(current));
    }
    if let Some(position) = current.filter(|position| next_offset <= *position) {
        return Ok(Receipt {
            cursor: position,
            message: None,
            inserted: false,
        });
    }
    let (message, inserted) = match input {
        Some((message, files)) => {
            let (id, inserted) = push::append_files(&mut write, scope, message, files).await?;
            (Some(id), inserted)
        }
        None => (None, false),
    };
    // Keep the Mail/other protocol cursors on the shared listener row. The
    // UPDATE precondition also handles a concurrent first insert by a legacy
    // listener which does not participate in the connection row lock.
    let cursor = sqlx::query_scalar::<_, String>(
        "INSERT INTO public.messenger_listener_state AS state
            (connection_id,platform,cursor,protocol_cursors,available,last_event_at)
         VALUES($1,$2,$3,jsonb_build_object($2::text,$3::text),true,clock_timestamp())
         ON CONFLICT(connection_id) DO UPDATE SET
            platform=excluded.platform,cursor=excluded.cursor,
            protocol_cursors=state.protocol_cursors || excluded.protocol_cursors,
            available=true,last_event_at=excluded.last_event_at,last_error=NULL,
            updated_at=clock_timestamp()
         WHERE coalesce(state.protocol_cursors->>$2, CASE WHEN state.platform=$2 THEN state.cursor END)
               IS NOT DISTINCT FROM $4
         RETURNING cursor",
    )
    .bind(scope.connection_id)
    .bind(scope.protocol)
    .bind(next_offset.to_string())
    .bind(prior)
    .fetch_optional(&mut *write)
    .await?;
    if cursor.is_none() {
        let current = parse_cursor(listener_state(&mut write, scope).await?.cursor.as_deref())?;
        return Err(IngressError::CursorMoved(current));
    }
    write.commit().await?;
    Ok(Receipt {
        cursor: next_offset,
        message,
        inserted,
    })
}

fn valid_key(value: &str) -> bool {
    !value.trim().is_empty() && !value.contains('\0') && value.chars().count() <= 512
}

fn safe_label(label: &str, fallback: &str) -> String {
    let label = if label.trim().is_empty() { fallback } else { label };
    label.chars().filter(|value| *value != '\0').take(500).collect()
}

fn profile(value: &Value) -> Map<String, Value> {
    let mut result = Map::new();
    for field in ["first_name", "last_name", "username", "language_code"] {
        if let Some(value) = value[field].as_str() {
            result.insert(
                field.to_owned(),
                Value::String(value.chars().filter(|value| *value != '\0').take(500).collect()),
            );
        }
    }
    for field in ["is_bot", "is_premium"] {
        if let Some(value) = value[field].as_bool() {
            result.insert(field.to_owned(), Value::Bool(value));
        }
    }
    result
}

async fn append(
    db: &mut Tx<'_>,
    scope: Scope,
    message: ObservedText<'_>,
    has_media: bool,
) -> Result<(Uuid, bool), IngressError> {
    if [message.remote_id, message.room_id, message.sender_id, message.recipient_id]
        .into_iter()
        .any(|value| !valid_key(value))
        || message.reply_to.is_some_and(|value| !valid_key(value))
        || message.sender_id == message.recipient_id
        || (!has_media && message.text.trim().is_empty())
        || message.text.contains('\0')
        || message.text.chars().count() > 100_000
    {
        return Err(IngressError::Invalid);
    }
    type Existing = (Uuid, Option<i32>, String, Option<String>, Option<String>, Option<String>);
    let existing = sqlx::query_as::<_, Existing>(
        "SELECT id,service_id,platform,room_id,user_id,metadata->>'recipient_id'
         FROM public.messenger_messages
         WHERE connection_id=$1 AND remote_message_id=$2 AND direction='inbound' FOR SHARE",
    )
    .bind(scope.connection_id)
    .bind(message.remote_id)
    .fetch_optional(&mut **db)
    .await?;
    if let Some((id, service, protocol, room, sender, recipient)) = existing {
        return if service == Some(scope.service_id)
            && protocol == scope.protocol
            && room.as_deref() == Some(message.room_id)
            && sender.as_deref() == Some(message.sender_id)
            && recipient.as_deref() == Some(message.recipient_id)
        {
            Ok((id, false))
        } else {
            Err(IngressError::Invalid)
        };
    }
    let sender_label = safe_label(message.sender_label, message.sender_id);
    let recipient_label = safe_label(message.recipient_label, message.recipient_id);
    let room_label = safe_label(message.room_label, message.room_id);
    sqlx::query(
        "INSERT INTO public.messenger_rooms (id,connection_id,external_id,label,kind,conversation_type)
         VALUES(gen_random_uuid(),$1,$2,$3,$4,'text') ON CONFLICT(connection_id,external_id) DO NOTHING",
    )
    .bind(scope.connection_id)
    .bind(message.room_id)
    .bind(room_label)
    .bind(message.room_kind.code())
    .execute(&mut **db)
    .await?;
    let room = sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM public.messenger_rooms WHERE connection_id=$1 AND external_id=$2
         AND kind=$3 AND conversation_type='text' AND deleted_at IS NULL FOR NO KEY UPDATE",
    )
    .bind(scope.connection_id)
    .bind(message.room_id)
    .bind(message.room_kind.code())
    .fetch_optional(&mut **db)
    .await?
    .ok_or(IngressError::Invalid)?;
    // Both participants must resolve when a reader hydrates the journal. Keep
    // the same identity lock order even if different accounts share a Service.
    let human = (message.sender_id, sender_label.as_str(), None);
    let bot = (message.recipient_id, recipient_label.as_str(), Some(scope.agent_id));
    let sender_first = human.0 < bot.0;
    let (first, second) = if sender_first { (human, bot) } else { (bot, human) };
    let first = resolve_identity(db, scope.service_id, first).await?;
    let second = resolve_identity(db, scope.service_id, second).await?;
    let ((sender, requester), (recipient, _)) = if sender_first {
        (first, second)
    } else {
        (second, first)
    };
    sqlx::query(
        "INSERT INTO public.messenger_room_users(room_id,user_id,role)
         VALUES($1,$2,'member'),($1,$3,'member') ON CONFLICT(room_id,user_id) DO NOTHING",
    )
    .bind(room)
    .bind(sender)
    .bind(recipient)
    .execute(&mut **db)
    .await?;
    let metadata = json!({
        "rust_external_observation":true,
        "sender_id":message.sender_id,"sender_display_name":sender_label,
        "sender_is_ai":false,"sender_agent_id":null,"sender_profile":profile(message.sender_profile),
        "recipient_id":message.recipient_id,
        "recipient_display_name":recipient_label,
        "recipient_agent_id":scope.agent_id,"recipient_is_ai":true,
    });
    let id = sqlx::query_scalar::<_, Uuid>(
        "INSERT INTO public.messenger_messages
            (id,connection_id,service_id,platform,remote_message_id,direction,messenger_room_id,
             messenger_user_id,sender_messenger_user_id,requester_user_id,room_id,user_id,text,
             reply_to,status,metadata,created_at)
         VALUES(gen_random_uuid(),$1,$2,$3,$4,'inbound',$5,$6,$6,$7,$8,$9,$10,$11,'received',$12,$13)
         RETURNING id",
    )
    .bind(scope.connection_id)
    .bind(scope.service_id)
    .bind(scope.protocol)
    .bind(message.remote_id)
    .bind(room)
    .bind(sender)
    .bind(requester)
    .bind(message.room_id)
    .bind(message.sender_id)
    .bind(message.text)
    .bind(message.reply_to)
    .bind(metadata)
    .bind(message.observed_at)
    .fetch_one(&mut **db)
    .await?;
    crate::core::websocket::notify(db, "chat.wake", None, serde_json::Value::Null).await?;
    sqlx::query("UPDATE public.messenger_rooms SET updated_at=clock_timestamp() WHERE id=$1")
        .bind(room)
        .execute(&mut **db)
        .await?;
    Ok((id, true))
}

pub(crate) async fn resolve_identity(
    db: &mut Tx<'_>,
    service_id: i32,
    (external_id, label, agent): (&str, &str, Option<i32>),
) -> Result<(Uuid, Option<i32>), IngressError> {
    sqlx::query(
        "INSERT INTO public.messenger_users (id,service_id,external_id,display_name,agent_id,is_ai)
         VALUES(gen_random_uuid(),$1,$2,$3,$4,$4::integer IS NOT NULL)
         ON CONFLICT(service_id,external_id) DO NOTHING",
    )
    .bind(service_id)
    .bind(external_id)
    .bind(label)
    .bind(agent)
    .execute(&mut **db)
    .await?;
    // Never turn a sender's provider profile into a local user mapping, or
    // overwrite an existing identity belonging to a different bot or agent.
    sqlx::query_as(
        "SELECT id,galaris_user_id FROM public.messenger_users
         WHERE service_id=$1 AND external_id=$2 AND deleted_at IS NULL
           AND agent_id IS NOT DISTINCT FROM $3
           AND is_ai=($3::integer IS NOT NULL)
           AND ($3::integer IS NULL OR galaris_user_id IS NULL) FOR SHARE",
    )
    .bind(service_id)
    .bind(external_id)
    .bind(agent)
    .fetch_optional(&mut **db)
    .await?
    .ok_or(IngressError::Invalid)
}

#[cfg(test)]
mod tests;
