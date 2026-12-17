//! Attach a canonical external observation to a consent-gated text round.
//!
//! This port does not reserve inference or deliver a reply. External execution
//! must recheck the account, contact and attempt before becoming runnable.

use sqlx::{Acquire, FromRow, Postgres, Transaction};
use uuid::Uuid;

use crate::app::messenger::external_ingress::{
    IngressError, Scope,
    input::{
        ContactAuthority, ExternalInput, InputStatus, archive_stale, contact_authority,
        ensure_pending_contact, lock_input, mark_admitted,
    },
};

type Tx<'a> = Transaction<'a, Postgres>;

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Admission {
    GoalReply,
    Frozen { round: Uuid },
    AwaitingConsent { round: Uuid, decision: Uuid },
    Refused { round: Option<Uuid> },
    AlreadyLinked { round: Uuid },
    Unavailable,
}

#[derive(FromRow)]
struct Round {
    id: Uuid,
    status: String,
    requester_user_id: Option<i32>,
    contact_authorization_pending: bool,
    contact_permission_key: Option<String>,
    collecting: bool,
}

/// Caller commits the durable round and its input together. In particular,
/// a half-written round never makes its source replyable.
pub(crate) async fn admit_observed_text(
    db: &mut Tx<'_>,
    scope: Scope,
    source: Uuid,
) -> Result<Admission, IngressError> {
    if !matches!(scope.protocol, "telegram" | "whatsapp" | "matrix" | "one_bot" | "nextcloud_talk") {
        return Ok(Admission::Unavailable);
    }
    let mut admission = db.begin().await?;
    let outcome = admit_in(&mut admission, scope, source).await?;
    admission.commit().await?;
    Ok(outcome)
}

async fn admit_in(db: &mut Tx<'_>, scope: Scope, source: Uuid) -> Result<Admission, IngressError> {
    // Messenger locks account and canonical room before Conversation locks
    // any round. Never infer identity from provider text or accept a receipt
    // from another account, room, participant or bot.
    let input = lock_input(db, scope, source).await?;
    // The Telegram text worker cannot process the files behind a caption.
    // Keep the entire observation in history, including after contact consent.
    if (!input.is_direct() && !matches!(scope.protocol,"matrix"|"one_bot"))
        || (scope.protocol == "telegram" && input.has_attachments())
        || (input.text().trim().is_empty()
            && (!matches!(scope.protocol, "whatsapp" | "matrix")
                || !crate::app::messenger::external_ingress::push::has_media(db, scope, source).await?))
    {
        return Ok(Admission::Unavailable);
    }
    if input.is_direct()
        && crate::app::goal::mcp::question::external::capture(db, scope, &input).await?
    {
        return Ok(Admission::GoalReply);
    }
    // A reverse WebSocket can deliver the reply before acknowledging
    // send_private_msg. Keep it available for Goal correlation until the
    // outstanding send is resolved, then let the queue revisit unrelated replies.
    if input.is_direct() && scope.protocol == "one_bot" && sqlx::query_scalar::<_,Uuid>(
        "UPDATE messenger_messages m SET metadata=metadata||'{\"awaiting_one_bot_receipt\":true}'::jsonb
         WHERE m.id=$1 AND m.status='received' AND m.reply_to IS NOT NULL AND EXISTS(
            SELECT FROM messenger_interactions i WHERE i.connection_id=m.connection_id
            AND i.room_id=m.messenger_room_id::text AND i.user_id=m.user_id
            AND i.kind='goal_referrer_question' AND i.status='PENDING'
            AND i.expires_at>clock_timestamp() AND i.metadata ? 'one_bot_delivery')
         RETURNING m.id")
        .bind(source).fetch_optional(&mut **db).await?.is_some() {
        return Ok(Admission::Unavailable);
    }
    let previous = linked_round(db, source, input.room()).await?;
    if let Some(round) = &previous {
        if !is_contact_pause(round, &input) {
            return Ok(Admission::AlreadyLinked { round: round.id });
        }
    }
    if !matches!(input.status(), InputStatus::Received | InputStatus::Failed) {
        return Ok(Admission::Unavailable);
    }
    if previous.is_none() && input.is_stale() {
        archive_stale(db, scope, &input).await?;
        return Ok(Admission::Unavailable);
    }

    let paused = match previous {
        Some(round) => Some(round),
        None => contact_pause(db, &input).await?,
    };
    if paused
        .as_ref()
        .is_some_and(|round| round.requester_user_id != input.requester_user_id())
    {
        // A later identity mapping never changes any previous input's
        // requester or allows a mixed-requester round.
        return Ok(Admission::Unavailable);
    }
    match contact_authority(db, scope, &input).await? {
        ContactAuthority::NeedsConsent { key, manager } => {
            if key != input.contact_key() {
                return Err(IngressError::Invalid);
            }
            let round = attach(db, &input, paused.as_ref(), true).await?;
            let question = consent_question(db, manager, input.sender_id(), scope.protocol).await?;
            let decision = ensure_pending_contact(db, scope, &input, &question).await?;
            Ok(Admission::AwaitingConsent { round, decision })
        }
        ContactAuthority::Refused => {
            let round = paused.map(|round| round.id);
            if let Some(round) = round {
                sqlx::query(
                    "UPDATE public.conversation_rounds SET status='CANCELLED', delivery_state='SKIPPED',
                         finished_at=clock_timestamp()
                     WHERE id=$1 AND status='PAUSED' AND contact_authorization_pending",
                )
                .bind(round)
                .execute(&mut **db)
                .await?;
            }
            Ok(Admission::Refused { round })
        }
        ContactAuthority::Allowed => {
            let frozen = frozen_round(db, input.room()).await?;
            if let Some(round) = &frozen
                && (paused.is_some()
                    || !round.collecting
                    || round.requester_user_id != input.requester_user_id()
                    || round.contact_permission_key.as_deref()
                        != Some(input.contact_key().as_str()))
            {
                // Preserve the single eligible FROZEN round. The observation
                // can be handled after that round is claimed or settles.
                return Ok(Admission::Unavailable);
            }
            let round = attach(db, &input, paused.as_ref().or(frozen.as_ref()), false).await?;
            if paused.is_some() {
                promote_contact_pause(db, scope, round, &input).await?;
            } else {
                mark_admitted(db, scope, &input, round).await?;
            }
            Ok(Admission::Frozen { round })
        }
    }
}

fn is_contact_pause(round: &Round, input: &ExternalInput) -> bool {
    round.status == "PAUSED"
        && round.collecting
        && round.contact_authorization_pending
        && round.contact_permission_key.as_deref() == Some(input.contact_key().as_str())
}

async fn linked_round(
    db: &mut Tx<'_>,
    source: Uuid,
    room: Uuid,
) -> Result<Option<Round>, IngressError> {
    let round = sqlx::query_as::<_, Round>(
        "SELECT r.id,r.status,r.requester_user_id,r.contact_authorization_pending,
                 r.contact_permission_key,
                 (r.voice_session_id IS NULL AND NOT r.effect_started AND NOT r.response_only
                    AND r.encrypted_checkpoint IS NULL AND r.attempt_count=0) AS collecting
         FROM public.conversation_round_messages l
         JOIN public.conversation_rounds r ON r.id=l.round_id
         WHERE l.message_id=$1 AND l.role='input' AND r.room_id=$2
         ORDER BY r.created_at DESC,r.id DESC LIMIT 1 FOR NO KEY UPDATE OF r",
    )
    .bind(source)
    .bind(room)
    .fetch_optional(&mut **db)
    .await?;
    if round.is_none()
        && sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM public.conversation_round_messages
                           WHERE message_id=$1 AND role='input')",
        )
        .bind(source)
        .fetch_one(&mut **db)
        .await?
    {
        return Err(IngressError::Invalid);
    }
    Ok(round)
}

async fn contact_pause(
    db: &mut Tx<'_>,
    input: &ExternalInput,
) -> Result<Option<Round>, sqlx::Error> {
    sqlx::query_as(
        "SELECT id,status,requester_user_id,contact_authorization_pending,
                 contact_permission_key,true AS collecting
         FROM public.conversation_rounds
         WHERE room_id=$1 AND contact_permission_key=$2 AND status='PAUSED'
           AND contact_authorization_pending AND voice_session_id IS NULL
           AND NOT effect_started AND NOT response_only
           AND encrypted_checkpoint IS NULL AND attempt_count=0
         ORDER BY created_at,id LIMIT 1 FOR NO KEY UPDATE",
    )
    .bind(input.room())
    .bind(input.contact_key())
    .fetch_optional(&mut **db)
    .await
}

async fn frozen_round(db: &mut Tx<'_>, room: Uuid) -> Result<Option<Round>, sqlx::Error> {
    sqlx::query_as(
        "SELECT id,status,requester_user_id,contact_authorization_pending,
                 contact_permission_key,
                 (voice_session_id IS NULL AND NOT effect_started AND NOT response_only
                    AND encrypted_checkpoint IS NULL AND attempt_count=0) AS collecting
         FROM public.conversation_rounds
         WHERE room_id=$1 AND status='FROZEN' FOR NO KEY UPDATE",
    )
    .bind(room)
    .fetch_optional(&mut **db)
    .await
}

async fn attach(
    db: &mut Tx<'_>,
    input: &ExternalInput,
    existing: Option<&Round>,
    pending: bool,
) -> Result<Uuid, sqlx::Error> {
    let round = match existing {
        Some(round) => round.id,
        None => {
            let language = language(db, input.requester_user_id()).await?;
            sqlx::query_scalar(
                "INSERT INTO public.conversation_rounds
                    (id,room_id,topic_id,requester_user_id,language,driver_code,status,
                     contact_permission_key,contact_authorization_pending)
                 VALUES(gen_random_uuid(),$1,$2,$3,$4,'internal',$5,$6,$7) RETURNING id",
            )
            .bind(input.room())
            .bind(input.topic_id())
            .bind(input.requester_user_id())
            .bind(language)
            .bind(if pending { "PAUSED" } else { "FROZEN" })
            .bind(input.contact_key())
            .bind(pending)
            .fetch_one(&mut **db)
            .await?
        }
    };
    let linked = sqlx::query(
        "INSERT INTO public.conversation_round_messages(round_id,message_id,role,sequence)
         SELECT $1,$2,'input',(SELECT coalesce(max(sequence),0)+1
                               FROM public.conversation_round_messages
                               WHERE round_id=$1 AND role='input')
         WHERE NOT EXISTS (SELECT FROM public.conversation_round_messages
                           WHERE round_id=$1 AND message_id=$2 AND role='input')",
    )
    .bind(round)
    .bind(input.id())
    .execute(&mut **db)
    .await?;
    if existing.is_some() && linked.rows_affected() == 1 {
        sqlx::query("UPDATE public.conversation_rounds SET topic_id=$2 WHERE id=$1")
            .bind(round)
            .bind(input.topic_id())
            .execute(&mut **db)
            .await?;
    }
    Ok(round)
}

async fn promote_contact_pause(
    db: &mut Tx<'_>,
    scope: Scope,
    round: Uuid,
    input: &ExternalInput,
) -> Result<(), IngressError> {
    let attached = sqlx::query_scalar::<_, Uuid>(
        "SELECT message_id FROM public.conversation_round_messages
         WHERE round_id=$1 AND role='input' AND consumed_at IS NULL ORDER BY sequence",
    )
    .bind(round)
    .fetch_all(&mut **db)
    .await?;
    if !attached.contains(&input.id()) {
        return Err(IngressError::Invalid);
    }
    let promoted = sqlx::query(
        "UPDATE public.conversation_rounds
         SET status='FROZEN',contact_authorization_pending=false
         WHERE id=$1 AND status='PAUSED' AND contact_authorization_pending",
    )
    .bind(round)
    .execute(&mut **db)
    .await?;
    if promoted.rows_affected() != 1 {
        return Err(IngressError::Invalid);
    }
    for source in attached {
        let prior = lock_input(db, scope, source).await?;
        if prior.room() != input.room()
            || prior.sender() != input.sender()
            || prior.requester_user_id() != input.requester_user_id()
            || !matches!(
                contact_authority(db, scope, &prior).await?,
                ContactAuthority::Allowed
            )
        {
            return Err(IngressError::Revoked);
        }
        mark_admitted(db, scope, &prior, round).await?;
    }
    Ok(())
}

async fn language(db: &mut Tx<'_>, user: Option<i32>) -> Result<&'static str, sqlx::Error> {
    let configured = sqlx::query_scalar::<_, Option<String>>(
        "SELECT coalesce((SELECT language FROM public.users WHERE id=$1),
                         (SELECT value FROM public.params WHERE name='DEFAULT_LANGUAGE'))",
    )
    .bind(user)
    .fetch_one(&mut **db)
    .await?;
    Ok(match configured.as_deref().map(str::trim) {
        Some("fr") => "fr",
        Some("zh" | "zh-CN" | "zh-TW") => "zh",
        _ => "en",
    })
}

async fn consent_question(
    db: &mut Tx<'_>,
    manager: i32,
    sender: &str,
    protocol: &str,
) -> Result<String, sqlx::Error> {
    let label = match protocol {
        "whatsapp" => "WhatsApp",
        "one_bot" => "OneBot",
        "nextcloud_talk" => "Nextcloud Talk",
        "matrix" => "Matrix",
        _ => "Telegram",
    };
    Ok(match language(db, Some(manager)).await? {
        "fr" => format!("Autoriser cet agent à répondre au contact {label} {sender} ?"),
        "zh" => format!("是否允许此代理回复 {label} 联系人 {sender}？"),
        _ => format!("Allow this agent to reply to {label} contact {sender}?"),
    })
}

#[cfg(test)]
pub(super) mod tests;
