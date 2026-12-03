//! Commit-bound invalidations for Deep, independently from ordinary rounds.

use galaris_database::{Error, PgConnection, Postgres, Transaction, query, query_scalar};
use galaris_messenger::standalone_room_read::visible_room_message_ids;

use crate::standalone_deep::TARGET_REF;

type Tx<'a> = Transaction<'a, Postgres>;
const CHANNEL: &str = "galaris_chat_commit";

async fn notify(
    tx: &mut Tx<'_>,
    phase: &str,
    room: &str,
    submission: &str,
    message: &str,
) -> Result<(), Error> {
    query("SELECT pg_catalog.pg_notify($1,$2)")
        .bind(CHANNEL)
        .bind(format!("{phase}:{room}:{submission}:{message}"))
        .execute(&mut **tx)
        .await?;
    Ok(())
}

/// Includes mode toggles, which are real journal receipts without a session.
pub async fn input(tx: &mut Tx<'_>, room: &str, message: &str) -> Result<(), Error> {
    let receipt: String = query_scalar(
        "SELECT id::text FROM public.deep_submissions WHERE message_id=$1::text::uuid",
    )
    .bind(message)
    .fetch_one(&mut **tx)
    .await?;
    notify(tx, "deep-input", room, &receipt, message).await
}

pub(crate) async fn state(
    tx: &mut Tx<'_>,
    room: &str,
    submission: &str,
    input: &str,
) -> Result<(), Error> {
    notify(tx, "deep-state", room, submission, input).await
}

pub(crate) async fn output(
    tx: &mut Tx<'_>,
    room: &str,
    submission: &str,
    reply: &str,
) -> Result<(), Error> {
    notify(tx, "deep-output", room, submission, reply).await
}

/// Notify contains identifiers, not visibility or state. Socket calls this
/// under the same read snapshot as each viewer's current dialogue/role check.
pub async fn linked(
    db: &mut PgConnection,
    room: &str,
    submission: &str,
    message: &str,
    phase: &str,
) -> Result<bool, Error> {
    if !matches!(phase, "deep-input" | "deep-state" | "deep-output") {
        return Ok(false);
    }
    let linked: bool = query_scalar(
        "SELECT EXISTS (
           SELECT FROM public.deep_submissions d
           JOIN public.messenger_messages i ON i.id=d.message_id
           JOIN public.messenger_rooms r ON r.id=i.messenger_room_id
           JOIN public.connections c ON c.id=r.connection_id AND c.id=i.connection_id
           JOIN public.services service ON service.id=c.service_id AND service.id=i.service_id AND service.code='chat'
           JOIN public.messenger_users human ON human.id=i.sender_messenger_user_id AND human.service_id=service.id
              AND human.galaris_user_id=i.requester_user_id AND NOT human.is_ai AND human.deleted_at IS NULL
           LEFT JOIN public.deep_sessions s ON s.id=d.session_id AND s.room_id=r.id
              AND s.driver_code='internal' AND s.agent_id=c.agent_id AND s.requester_user_id=i.requester_user_id
              AND s.target->>'target_ref'=$5
           WHERE d.id=$2::text::uuid AND r.id=$1::text::uuid AND r.kind='direct'
             AND r.conversation_type='text' AND r.deleted_at IS NULL
             AND i.direction='inbound' AND i.platform='internal' AND i.status='admitted' AND i.deleted_at IS NULL
             AND CASE $4::text
                 WHEN 'deep-input' THEN i.id=$3::text::uuid AND
                    (s.id IS NOT NULL OR d.state='toggle' AND d.session_id IS NULL)
                 WHEN 'deep-state' THEN i.id=$3::text::uuid AND s.id IS NOT NULL
                    AND d.state IN ('queued','running','cancelled','failed','interrupted','completed')
                 WHEN 'deep-output' THEN s.id IS NOT NULL AND d.state='completed' AND EXISTS (
                    SELECT FROM public.messenger_messages reply
                     JOIN public.messenger_users sender ON sender.id=reply.sender_messenger_user_id
                         AND sender.is_ai AND sender.agent_id=s.agent_id AND sender.service_id=i.service_id
                         AND sender.deleted_at IS NULL
                     JOIN public.llm_calls call ON call.id=d.id AND call.deep_submission_id=d.id
                         AND call.deep_session_id=s.id AND call.agent_id=s.agent_id AND call.purpose='conversation.deep'
                         AND call.status='completed' AND call.upstream_request_id IS NOT NULL AND call.deleted_at IS NULL
                    WHERE reply.id=$3::text::uuid AND reply.id=d.response_message_id
                      AND reply.messenger_room_id=r.id AND reply.connection_id=c.id AND reply.service_id=i.service_id
                      AND reply.reply_to=i.remote_message_id AND reply.platform='internal'
                      AND reply.direction='outbound' AND reply.status='accepted' AND reply.deleted_at IS NULL
                      AND reply.metadata->>'deep_session'=s.id::text AND reply.metadata->>'deep_submission'=d.id::text
                 )
                 ELSE false
             END
        )",
    ).bind(room).bind(submission).bind(message).bind(phase).bind(TARGET_REF).fetch_one(&mut *db).await?;
    Ok(linked
        && (phase == "deep-state"
            || visible_room_message_ids(db, room, &[message.to_owned()])
                .await?
                .contains(message)))
}
