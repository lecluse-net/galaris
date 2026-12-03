//! A commit-bound hint for an existing round and exact canonical message.

use galaris_database::{Error, PgConnection, Postgres, Transaction, query, query_scalar};

// Keep in sync with the standalone Socket transport's subscription.
const CHANNEL: &str = "galaris_chat_commit";

pub async fn notify_message(
    tx: &mut Transaction<'_, Postgres>,
    room: &str,
    round: &str,
    message: &str,
    published: bool,
) -> Result<(), Error> {
    let stage = if published { "output" } else { "input" };
    query("SELECT pg_catalog.pg_notify($1,$2)")
        .bind(CHANNEL)
        .bind(format!("{stage}:{room}:{round}:{message}"))
        .execute(&mut **tx)
        .await?;
    Ok(())
}

/// NOTIFY carries no authority. Confirm the real input or terminal output
/// against the committed round before a consumer can project the message.
pub async fn linked_message(
    db: &mut PgConnection,
    room: &str,
    round: &str,
    message: &str,
    published: bool,
) -> Result<bool, Error> {
    let role = if published { "output" } else { "input" };
    query_scalar(
        "SELECT EXISTS (
           SELECT 1 FROM public.conversation_rounds r
           JOIN public.conversation_round_messages l ON l.round_id=r.id
           WHERE r.room_id=$1::text::uuid AND r.id=$2::text::uuid
             AND r.driver_code='internal' AND l.message_id=$3::text::uuid AND l.role=$4
             AND (
               (r.voice_session_id IS NULL AND (NOT $5
                 OR (r.status='SUCCEEDED' AND r.delivery_state='DELIVERED' AND (
                     EXISTS (SELECT 1 FROM public.llm_calls c
                         WHERE c.conversation_round_id=r.id AND c.status='completed')
                     OR EXISTS (
                         SELECT 1 FROM public.service_action_authorizations a
                         WHERE NOT r.response_only AND a.context_key='round:'||r.id::text
                           AND a.id::text=(r.execution_result#>>'{metadata,native_task_approval}')
                           AND a.approver_user_id=r.requester_user_id AND a.decision_source='human'
                           AND a.source='mcp' AND a.runtime='internal' AND a.mode='ask'
                           AND a.policy_name=$6
                           AND a.capability_kind='tool' AND a.capability_name='task_run'
                           AND (
                               (a.status='completed' AND r.effect_started AND EXISTS (
                                   SELECT 1 FROM public.conversation_task_links t
                                   WHERE t.round_id=r.id AND t.action_key='task-create:'||a.operation_key
                                     AND t.task_id::text=(r.execution_result#>>'{metadata,task_id}')
                               ))
                               OR (a.status='denied' AND NOT r.effect_started AND NOT EXISTS (
                                   SELECT 1 FROM public.conversation_task_links t WHERE t.round_id=r.id
                               ))
                           )
                     )))))
               OR (r.response_only AND EXISTS (
                 SELECT 1 FROM public.voice_sessions s
                 JOIN public.messenger_messages m ON m.id=l.message_id AND m.messenger_room_id=s.messenger_room_id
                 WHERE s.id=r.voice_session_id AND s.messenger_room_id=r.room_id
                   AND s.requester_user_id=r.requester_user_id AND s.deleted_at IS NULL
                   AND m.platform='internal'
                   AND m.remote_message_id=format('voice:%s:round:%s:%s:%s:%s',s.id,r.id,
                       l.role,coalesce(l.response_sequence,0),l.sequence)
                   AND ((NOT $5 AND m.direction='inbound' AND m.status='received'
                             AND m.requester_user_id=r.requester_user_id)
                        OR ($5 AND r.status='COMPLETED' AND m.direction='outbound' AND m.status='delivered'))
               ))
             )
         )",
    )
    .bind(room)
    .bind(round)
    .bind(message)
    .bind(role)
    .bind(published)
    .bind(crate::chat_approved_task::PROFILE)
    .fetch_one(db)
    .await
}
