//! Resolve one canonical external input without granting its dispatch.

use sqlx::FromRow;
use uuid::Uuid;

use super::super::requests;
use super::{IngressError, RoomKind, Scope, Tx, lock_scope};
use crate::app::agent::dialogue::lock_human_dialogue;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum InputStatus {
    Received,
    Failed,
    Admitted,
    DreamOnly,
}

pub(crate) enum ContactAuthority {
    Allowed,
    NeedsConsent { key: String, manager: i32 },
    Refused,
}

#[derive(FromRow)]
pub(crate) struct ExternalInput {
    pub(in crate::app::messenger) id: Uuid,
    connection_id: i32,
    pub(in crate::app::messenger) room: Uuid,
    pub(in crate::app::messenger) room_locator: String,
    pub(in crate::app::messenger) kind: String,
    pub(in crate::app::messenger) remote: String,
    pub(in crate::app::messenger) sender: Uuid,
    pub(in crate::app::messenger) sender_external: String,
    pub(in crate::app::messenger) sender_label: String,
    linked_user: Option<i32>,
    requester: Option<i32>,
    pub(in crate::app::messenger) bot: Uuid,
    pub(in crate::app::messenger) bot_external: String,
    pub(in crate::app::messenger) bot_label: String,
    pub(in crate::app::messenger) topic: Option<Uuid>,
    room_topic: Option<Uuid>,
    pub(in crate::app::messenger) topic_overridden: bool,
    status: String,
    admitted_round: Option<String>,
    dream_only: bool,
    text: String,
    has_attachments: bool,
    directed: bool,
    deferred: bool,
}

impl ExternalInput {
    pub(crate) fn id(&self) -> Uuid { self.id }
    pub(crate) fn room(&self) -> Uuid { self.room }
    pub(crate) fn room_id(&self) -> &str { &self.room_locator }
    pub(crate) fn sender(&self) -> Uuid { self.sender }
    pub(crate) fn sender_id(&self) -> &str { &self.sender_external }
    pub(crate) fn recipient_id(&self) -> &str { &self.bot_external }
    pub(crate) fn belongs_to(&self, round: Uuid) -> bool {
        self.admitted_round.as_deref() == Some(round.to_string().as_str())
    }
    pub(crate) fn requester_user_id(&self) -> Option<i32> { self.requester }
    pub(crate) fn text(&self) -> &str { &self.text }
    pub(crate) fn has_attachments(&self) -> bool { self.has_attachments }
    pub(crate) fn directed(&self) -> bool { self.directed }
    pub(crate) fn topic_id(&self) -> Option<Uuid> {
        if self.topic_overridden { self.topic } else { self.room_topic.or(self.topic) }
    }
    pub(crate) fn is_direct(&self) -> bool { self.kind == "direct" }
    pub(crate) fn contact_key(&self) -> String {
        format!("messenger-contact:{}:{}", self.connection_id, self.sender)
    }

    pub(crate) fn status(&self) -> InputStatus {
        match self.status.as_str() {
            "admitted" if self.dream_only => InputStatus::DreamOnly,
            "admitted" => InputStatus::Admitted,
            "failed" => InputStatus::Failed,
            // The SQL only constructs records with these three statuses.
            _ => InputStatus::Received,
        }
    }

    pub(in crate::app::messenger) fn room_kind(&self) -> RoomKind {
        if self.kind == "direct" { RoomKind::Direct } else { RoomKind::Group }
    }

    pub(in crate::app::messenger) fn same_destination(&self, other: &Self) -> bool {
        self.id == other.id
            && self.room == other.room
            && self.room_locator == other.room_locator
            && self.kind == other.kind
            && self.remote == other.remote
            && self.sender == other.sender
            && self.sender_external == other.sender_external
            && self.bot == other.bot
            && self.bot_external == other.bot_external
    }
}

/// Only called on a newly inserted Telegram observation in its polling
/// transaction. The booleans are derived by the adapter before removing
/// mentions, never copied from the provider's sender profile or text.
pub(crate) async fn annotate_poll(
    db: &mut Tx<'_>,
    scope: Scope,
    source: Uuid,
    directed: bool,
    omitted: bool,
) -> Result<(), IngressError> {
    let count = sqlx::query(
        "UPDATE public.messenger_messages
         SET metadata=metadata || jsonb_build_object('directed_at_bot',$4::bool,'omitted_attachment',$5::bool)
         WHERE id=$1 AND connection_id=$2 AND service_id=$3 AND platform='telegram'
           AND direction='inbound' AND status='received' AND deleted_at IS NULL",
    )
    .bind(source)
    .bind(scope.connection_id)
    .bind(scope.service_id)
    .bind(directed)
    .bind(omitted)
    .execute(&mut **db)
    .await?;
    if count.rows_affected() != 1 {
        return Err(IngressError::Revoked);
    }
    Ok(())
}

/// Lock the live account, exact canonical input, its room and members. The
/// connection serializes this with ingest, and the room precedes any round
/// lock the caller takes. Never trust a requester claimed by provider text.
pub(crate) async fn lock_input(
    db: &mut Tx<'_>,
    scope: Scope,
    source: Uuid,
) -> Result<ExternalInput, IngressError> {
    lock_scope(db, scope).await?;
    lock_round_inputs(db, scope, &[source]).await?.pop().ok_or(IngressError::Revoked)
}

/// The caller must already hold `lock_scope` in this transaction. Preserve
/// the supplied sequence, deny a partially missing batch and check the common
/// requester once. Each row still needs its round and sender checked by the
/// caller before using the locked contact authority.
pub(crate) async fn lock_round_inputs(
    db: &mut Tx<'_>,
    scope: Scope,
    sources: &[Uuid],
) -> Result<Vec<ExternalInput>, IngressError> {
    if sources.is_empty() {
        return Err(IngressError::Invalid);
    }
    let inputs = sqlx::query_as::<_, ExternalInput>(
        "SELECT input.id,input.connection_id,room.id AS room,room.external_id AS room_locator,room.kind,
                input.remote_message_id AS remote,input.topic_id AS topic,room.topic_id AS room_topic,
                input.topic_overridden,
                human.id AS sender,human.external_id AS sender_external,human.display_name AS sender_label,
                human.galaris_user_id AS linked_user,input.requester_user_id AS requester,
                bot.id AS bot,bot.external_id AS bot_external,bot.display_name AS bot_label,
                input.status,input.text,
                (input.metadata->'directed_at_bot' IS NOT DISTINCT FROM 'true'::jsonb) AS directed,
                (input.metadata->'omitted_attachment' IS NOT DISTINCT FROM 'true'::jsonb
                 OR input.attachments <> '[]'::jsonb OR EXISTS (
                    SELECT FROM public.messenger_message_files WHERE message_id=input.id
                )) AS has_attachments,
                input.metadata->>'rust_external_admitted_round' AS admitted_round,
                input.metadata->'rust_deferred_input' IS NOT DISTINCT FROM 'true'::jsonb AS deferred,
                (input.metadata#>>'{inbound_admission,disposition}' IS NOT DISTINCT FROM 'dream_only') AS dream_only
         FROM unnest($1::uuid[]) WITH ORDINALITY AS requested(message_id,position)
         JOIN public.messenger_messages input ON input.id=requested.message_id
         JOIN public.messenger_rooms room ON room.id=input.messenger_room_id
              AND room.connection_id=input.connection_id AND room.external_id=input.room_id
              AND room.conversation_type='text' AND room.kind IN ('direct','group') AND room.deleted_at IS NULL
         JOIN public.messenger_users human ON human.id=input.sender_messenger_user_id
              AND human.id=input.messenger_user_id AND human.external_id=input.user_id
              AND human.service_id=input.service_id AND human.deleted_at IS NULL
              AND NOT human.is_ai AND human.agent_id IS NULL
         JOIN public.messenger_room_users human_member ON human_member.room_id=room.id
              AND human_member.user_id=human.id
         JOIN public.messenger_users bot ON bot.external_id=input.metadata->>'recipient_id'
              AND bot.service_id=input.service_id AND bot.agent_id=$5 AND bot.is_ai
              AND bot.galaris_user_id IS NULL AND bot.deleted_at IS NULL
         JOIN public.messenger_room_users bot_member ON bot_member.room_id=room.id
              AND bot_member.user_id=bot.id
         WHERE input.connection_id=$2 AND input.service_id=$3 AND input.platform=$4
           AND input.direction='inbound' AND input.status IN ('received','failed','admitted')
           AND (input.requester_user_id IS NULL OR input.requester_user_id=human.galaris_user_id)
           AND input.deleted_at IS NULL AND ($4 <> 'telegram' OR EXISTS (
               SELECT FROM public.messenger_listener_state listener
               WHERE listener.connection_id=$2 AND listener.protocol_cursors->>'telegram_bot'=bot.external_id))
         ORDER BY requested.position
         FOR NO KEY UPDATE OF room,input FOR SHARE OF human,human_member,bot,bot_member",
    )
    .bind(sources)
    .bind(scope.connection_id)
    .bind(scope.service_id)
    .bind(scope.protocol)
    .bind(scope.agent_id)
    .fetch_all(&mut **db)
    .await?;
    if inputs.len() != sources.len()
        || inputs.iter().zip(sources).any(|(input, id)| {
            input.id != *id || input.requester != inputs[0].requester
        })
    {
        return Err(IngressError::Revoked);
    }
    if let Some(requester) = inputs[0].requester
        && crate::core::user::lock_active(db, requester)
            .await?
            .is_none()
    {
        return Err(IngressError::Revoked);
    }
    Ok(inputs)
}

async fn current_input(
    db: &mut Tx<'_>,
    scope: Scope,
    input: &ExternalInput,
) -> Result<ExternalInput, IngressError> {
    let live = lock_input(db, scope, input.id).await?;
    if !input.same_destination(&live) {
        return Err(IngressError::Revoked);
    }
    Ok(live)
}

pub(crate) async fn contact_authority(
    db: &mut Tx<'_>,
    scope: Scope,
    input: &ExternalInput,
) -> Result<ContactAuthority, IngressError> {
    let live = current_input(db, scope, input).await?;
    live_contact_authority(db, scope, &live).await
}

/// Used only while the same transaction holds the exact account, input,
/// participants and requester from `lock_input` or `lock_round_inputs`.
pub(crate) async fn live_contact_authority(
    db: &mut Tx<'_>,
    scope: Scope,
    input: &ExternalInput,
) -> Result<ContactAuthority, IngressError> {
    if input.connection_id != scope.connection_id || input.status() == InputStatus::DreamOnly {
        return Ok(ContactAuthority::Refused);
    }
    if let Some(user) = input.linked_user.filter(|user| Some(*user) == input.requester)
        && lock_human_dialogue(db, scope.agent_id, user).await?
    {
        return Ok(ContactAuthority::Allowed);
    }
    let Some(manager) = crate::app::agent::lock_active_manager(db, scope.agent_id).await? else {
        return Ok(ContactAuthority::Refused);
    };
    let key = input.contact_key();
    let decision = sqlx::query_scalar::<_, Option<bool>>(
        "SELECT allowed FROM public.permission_decisions
         WHERE agent_id=$1 AND permission_key=$2 AND approver_user_id=$3
           AND deleted_at IS NULL FOR SHARE",
    )
    .bind(scope.agent_id)
    .bind(&key)
    .bind(manager)
    .fetch_optional(&mut **db)
    .await?
    .flatten();
    Ok(match decision {
        Some(true) => ContactAuthority::Allowed,
        Some(false) => ContactAuthority::Refused,
        None => ContactAuthority::NeedsConsent { key, manager },
    })
}

/// Commit the manager's prompt and its decision with the paused round.
pub(crate) async fn ensure_pending_contact(
    db: &mut Tx<'_>,
    scope: Scope,
    input: &ExternalInput,
    language: &str,
    question: &str,
) -> Result<Uuid, IngressError> {
    if question.trim().is_empty() || question.contains('\0') {
        return Err(IngressError::Invalid);
    }
    let ContactAuthority::NeedsConsent { key, manager } =
        contact_authority(db, scope, input).await?
    else {
        return Err(IngressError::Revoked);
    };
    requests::request_permission(
        db,
        requests::Request {
            agent: scope.agent_id,
            manager,
            key: &key,
            language,
            question,
            always: None,
        },
    )
    .await
    .map_err(|_| sqlx::Error::Protocol("Contact permission request unavailable".into()))?;
    sqlx::query_scalar(
        "SELECT id FROM public.permission_decisions
         WHERE agent_id=$1 AND permission_key=$2 AND approver_user_id=$3
           AND allowed IS NULL AND deleted_at IS NULL FOR SHARE",
    )
    .bind(scope.agent_id)
    .bind(&key)
    .bind(manager)
    .fetch_optional(&mut **db)
    .await?
    .ok_or(IngressError::Revoked)
}

/// Test replay can present a stale descriptor across changes of consent.
/// Reload the exact input before exercising the locked admission path.
#[cfg(test)]
pub(crate) async fn mark_admitted(
    db: &mut Tx<'_>,
    scope: Scope,
    input: &ExternalInput,
    round: Uuid,
) -> Result<(), IngressError> {
    let live = current_input(db, scope, input).await?;
    mark_locked_admitted(db, scope, &live, round).await
}

/// The same transaction must hold the live account and input locks from
/// `lock_input` or `lock_round_inputs`. Check consent and the round link
/// before admitting even a previously paused source.
pub(crate) async fn mark_locked_admitted(
    db: &mut Tx<'_>,
    scope: Scope,
    live: &ExternalInput,
    round: Uuid,
) -> Result<(), IngressError> {
    if !matches!(
        live_contact_authority(db, scope, live).await?,
        ContactAuthority::Allowed
    ) {
        return Err(IngressError::Revoked);
    }
    let round_key = round.to_string();
    if live.admitted_round.as_deref().is_some_and(|existing| existing != round_key.as_str()) {
        return Err(IngressError::Revoked);
    }
    let linked = sqlx::query_scalar::<_, Uuid>(
        "SELECT round.id FROM public.conversation_rounds round
         JOIN public.conversation_round_messages source ON source.round_id=round.id
              AND source.role='input' AND source.message_id=$2
         WHERE round.id=$1 AND round.room_id=$3 AND round.requester_user_id IS NOT DISTINCT FROM $4
           AND NOT round.contact_authorization_pending AND round.voice_session_id IS NULL
           AND ($5 OR (round.status='FROZEN' AND round.contact_permission_key=$6))
           AND ($7 OR NOT EXISTS (SELECT FROM public.conversation_round_messages duplicate
                 WHERE duplicate.message_id=$2 AND duplicate.role='input' AND duplicate.round_id<>$1))
         FOR SHARE OF round,source",
    )
    .bind(round)
    .bind(live.id)
    .bind(live.room)
    .bind(live.requester)
    .bind(live.status() == InputStatus::Admitted)
    .bind(live.contact_key())
    .bind(live.admitted_round.is_some())
    .fetch_optional(&mut **db)
    .await?;
    if linked.is_none() {
        return Err(IngressError::Revoked);
    }
    if live.status() != InputStatus::Admitted {
        let updated = sqlx::query(
            "UPDATE public.messenger_messages SET status='admitted',last_error=NULL,
                metadata=(metadata - 'rust_deferred_input') || jsonb_build_object('rust_external_admitted_round',$2::uuid)
             WHERE id=$1 AND status IN ('received','failed')",
        )
        .bind(live.id)
        .bind(round)
        .execute(&mut **db)
        .await?;
        if updated.rows_affected() != 1 {
            return Err(IngressError::Revoked);
        }
    }
    Ok(())
}

/// Record only a live input explicitly deferred by the admission path. A
/// generic scan of unlinked messages could replay archived history or refusals.
pub(crate) async fn set_deferred(
    db: &mut Tx<'_>,
    scope: Scope,
    input: &ExternalInput,
    deferred: bool,
) -> Result<bool, IngressError> {
    if input.deferred == deferred {
        return Ok(deferred);
    }
    let saved = sqlx::query(
        "UPDATE public.messenger_messages m
         SET metadata=CASE WHEN $4 THEN metadata || jsonb_build_object('rust_deferred_input',true)
                           ELSE metadata - 'rust_deferred_input' END
         WHERE id=$1 AND connection_id=$2 AND platform=$3 AND direction='inbound'
           AND status='received' AND deleted_at IS NULL
           AND metadata->'rust_external_observation'='true'::jsonb
           AND NOT metadata ? 'native_goal_reply'
           AND ($4 OR metadata ? 'rust_deferred_input')
           AND NOT EXISTS (SELECT FROM public.conversation_round_messages l
                           WHERE l.message_id=m.id AND l.role='input')",
    )
    .bind(input.id)
    .bind(scope.connection_id)
    .bind(scope.protocol)
    .bind(deferred)
    .execute(&mut **db)
    .await?;
    Ok(saved.rows_affected() == 1)
}

/// A reply can arrive before the channel acknowledges the corresponding send.
/// Keep it available for correlation while the interaction is still pending.
pub(crate) async fn awaiting_reply_receipt(
    db: &mut Tx<'_>,
    scope: Scope,
    input: &ExternalInput,
) -> Result<bool, sqlx::Error> {
    if scope.protocol != "one_bot" && Some(scope.protocol) != crate::modules::ROOM_PROTOCOL
        || !input.is_direct()
        || input.status() != InputStatus::Received
    {
        return Ok(false);
    }
    let pending = sqlx::query_scalar::<_, Uuid>(
        "UPDATE public.messenger_messages m
         SET metadata=metadata || jsonb_build_object('awaiting_'||m.platform||'_receipt',true)
         WHERE m.id=$1 AND m.connection_id=$2 AND m.platform=$3
           AND m.status='received' AND m.reply_to IS NOT NULL AND EXISTS (
             SELECT FROM public.messenger_interactions i WHERE i.connection_id=m.connection_id
               AND i.room_id=m.messenger_room_id::text AND i.user_id=m.user_id
               AND i.kind IN ('goal_referrer_question','question') AND i.status='PENDING'
               AND (i.expires_at IS NULL OR i.expires_at>clock_timestamp()) AND i.metadata ? (m.platform||'_delivery'))
         RETURNING m.id",
    )
    .bind(input.id)
    .bind(scope.connection_id)
    .bind(scope.protocol)
    .fetch_optional(&mut **db)
    .await?;
    Ok(pending.is_some())
}

/// Keep an explicit history import available to Dream. An elapsed delay
/// in a live queue is never evidence that a message was imported.
pub(crate) async fn archive_import(
    db: &mut Tx<'_>,
    scope: Scope,
    input: &ExternalInput,
) -> Result<bool, IngressError> {
    let live = current_input(db, scope, input).await?;
    if live.status() == InputStatus::DreamOnly {
        return Ok(true);
    }
    if !matches!(live.status(), InputStatus::Received | InputStatus::Failed) {
        return Ok(false);
    }
    let updated = sqlx::query(
        "UPDATE public.messenger_messages
         SET status='admitted',last_error=NULL,metadata=metadata || jsonb_build_object(
             'inbound_admission',jsonb_build_object('disposition','dream_only',
             'reason','history_import','decided_at',clock_timestamp(),
             'age_seconds', floor(extract(epoch from (clock_timestamp()-created_at)))) )
         WHERE id=$1 AND status IN ('received','failed')
           AND NOT EXISTS (SELECT FROM public.conversation_round_messages source
               WHERE source.message_id=$1 AND source.role='input')",
    )
    .bind(live.id)
    .execute(&mut **db)
    .await?;
    Ok(updated.rows_affected() == 1)
}
