use sqlx::PgPool;
use uuid::Uuid;

use crate::core::authorize;

use super::native_text::{LaunchError, WORKER};

/// Correlated to the already scoped Task (alias `t`). The accepted Chat
/// command proves ownership before a Task attempt exists. A terminal Task
/// keeps that historical source and, when delivered, its exact output receipt.
pub(super) const QUEUED_CHAT_LINK: &str = r#"
    SELECT l.id FROM public.conversation_task_links l
    JOIN public.conversation_rounds r ON r.id=l.round_id
    JOIN public.conversation_round_attempts prepared ON prepared.round_id=r.id
         AND prepared.attempt_number=r.attempt_count
         AND prepared.worker_id='rust-native-chat-task-objective'
         AND prepared.status='SUCCESS' AND prepared.finished_at IS NOT NULL
    JOIN public.llm_inferences i ON i.id=prepared.id AND i.status='completed'
         AND i.requester_user_id=r.requester_user_id
    JOIN public.llm_inference_attempts settled ON settled.inference_id=i.id
         AND settled.number=i.generation AND settled.status='completed'
         AND settled.completed_at IS NOT NULL AND settled.result->'success'='true'::jsonb
    JOIN public.messenger_rooms room ON room.id=r.room_id
    JOIN public.connections c ON c.id=room.connection_id AND c.agent_id=t.agent_id
    JOIN public.services service ON service.id=c.service_id AND service.code='chat'
    JOIN public.conversation_round_messages source ON source.round_id=r.id
         AND source.role='input' AND source.sequence=1 AND source.consumed_at IS NOT NULL
         AND source.message_id=t.messenger_message_id
    JOIN public.messenger_messages input ON input.id=source.message_id
         AND input.messenger_room_id=room.id AND input.connection_id=c.id AND input.service_id=service.id
         AND input.platform='internal' AND input.direction='inbound'
         AND input.requester_user_id=t.requester_user_id AND input.created_by=t.requester_user_id
    JOIN public.conversation_round_messages output ON output.round_id=r.id AND output.role='output'
         AND output.sequence=1 AND output.response_sequence=1
    JOIN public.messenger_messages ack ON ack.id=output.message_id
         AND ack.messenger_room_id=room.id AND ack.connection_id=c.id AND ack.service_id=service.id
         AND ack.platform='internal' AND ack.direction='outbound'
         AND ack.messenger_user_id=input.sender_messenger_user_id
         AND ack.remote_message_id='standalone-round:' || r.id::text
         AND ack.metadata->'conversation_round_id'=to_jsonb(r.id)
         AND ack.text=r.execution_result->>'result'
    WHERE l.task_id=t.id AND l.action_key=t.data->>'conversation_action_key'
      AND l.action_key ~ '^direct-submit:[0-9a-f]{32}$'
      AND l.notification_lease_token IS NULL AND l.notification_lease_expires_at IS NULL
      AND l.notification_task_attempt_count=0
      AND (
           (t.status='CREATE' AND l.notification_state='IDLE' AND l.notification_message_id IS NULL
                AND input.status='admitted' AND ack.status='accepted')
           OR (t.status='ERROR' AND t.last_error IS NOT NULL AND (
                (l.notification_state='SKIPPED' AND l.notification_message_id IS NULL)
                OR (l.notification_state='DELIVERED' AND EXISTS (
                    SELECT FROM public.messenger_messages reply
                    JOIN public.messenger_users sender ON sender.id=reply.sender_messenger_user_id
                         AND sender.service_id=service.id AND sender.agent_id=t.agent_id AND sender.is_ai
                         AND sender.external_id='agent:' || t.agent_id::text
                    WHERE reply.id=l.notification_message_id AND reply.messenger_room_id=room.id
                      AND reply.connection_id=c.id AND reply.service_id=service.id
                      AND reply.room_id=input.room_id AND reply.user_id=input.user_id
                      AND reply.messenger_user_id=input.sender_messenger_user_id
                      AND reply.topic_id IS NOT DISTINCT FROM input.topic_id
                      AND reply.topic_overridden=input.topic_overridden AND reply.reply_to IS NULL
                      AND reply.platform='internal' AND reply.direction='outbound' AND reply.status='accepted'
                      AND reply.remote_message_id='standalone-task:' || l.id::text || ':0'
                      AND reply.metadata @> jsonb_build_object(
                          'conversation_round_id',r.id,'conversation_task_link_id',l.id,
                          'task_id',t.id,'task_attempt_count',0,'sender_agent_id',t.agent_id)
                ))
           ))
      )
      AND t.lease_owner='rust-task-text' AND t.attempt_count=0
      AND t.lease_token IS NULL AND t.lease_expires_at IS NULL AND NOT t.cancel_requested
      AND t.plan IS NULL AND t.execution_result IS NULL AND t.dispatch_result IS NULL
      AND t.parent_id IS NULL AND t.source_task_id IS NULL AND t.goal_id IS NULL
      AND t.requester_agent_id IS NULL AND t.requester_user_id=r.requester_user_id
      AND NOT EXISTS (SELECT FROM public.task_attempts p WHERE p.task_id=t.id)
      AND t.messenger_connection_id=c.id AND t.message_platform='internal' AND t.message_group_id=room.id::text
      AND t.data->>'origin'='conversation' AND t.data->'conversation_round_id'=to_jsonb(r.id)
      AND t.data->'message_id'=to_jsonb(input.id)
      AND room.kind='direct' AND room.conversation_type='text' AND r.voice_session_id IS NULL
      AND r.status='SUCCEEDED' AND r.delivery_state='DELIVERED' AND r.effect_started
      AND r.finished_at IS NOT NULL AND r.lease_token IS NULL AND r.lease_expires_at IS NULL
      AND r.execution_result#>'{metadata,deterministic_control}'='true'::jsonb
      AND i.request->>'purpose'='conversation.task_objective'
      AND i.request->'run_id'=to_jsonb(r.id) AND i.request->'agent_id'=to_jsonb(t.agent_id)
      AND i.authority->>'source_kind'='conversation'
      AND i.authority->>'source_id'='round:' || r.id::text || ':attempt:' || prepared.id::text
      AND i.authority->'conversation_input_id'=to_jsonb(input.id)
      AND i.authority#>>'{origin_claim,kind}'='task_objective'
      AND i.authority#>'{origin_claim,input_id}'=to_jsonb(input.id)
      AND i.authority#>'{origin_claim,round,round_id}'=to_jsonb(r.id)
      AND i.authority#>'{origin_claim,round,attempt_id}'=to_jsonb(prepared.id)
      AND i.authority#>'{origin_claim,round,lease_token}'=to_jsonb(prepared.lease_token)
      AND i.authority#>'{origin_claim,round,agent_id}'=to_jsonb(t.agent_id)
      AND jsonb_typeof(i.authority#>'{origin_claim,role_id}') IN ('number','null')
"#;

/// Record the public cancellation while the current native attempt still owns
/// the task, or before an admitted Chat Task has acquired its first lease.
pub(super) async fn cancel(
    pool: &PgPool,
    task_id: Uuid,
    user_id: i32,
    role_id: Option<i32>,
    expected_revision: i32,
    message: &str,
) -> Result<(), LaunchError> {
    let mut transaction = pool.begin().await?;
    if !authorize::lock_any(&mut transaction, user_id, role_id, &["TASK_EDIT"]).await? {
        return Err(LaunchError::Forbidden);
    }
    let manage_all =
        authorize::lock_any(&mut transaction, user_id, role_id, &["AGENT_MANAGE_ALL"]).await?;
    let query = format!(
        "SELECT t.revision, (
            NOT t.cancel_requested AND t.lease_owner IS NOT DISTINCT FROM $4
            AND (
              (t.status IN ('CREATE','EXEC') AND EXISTS (
                 SELECT FROM public.task_attempts p WHERE p.task_id=t.id AND p.worker_id=$4
                   AND p.lease_token=t.lease_token AND p.status='CLAIMED' AND p.finished_at IS NULL
                   AND (t.status='EXEC' OR
                        (p.phase='CREATE' AND jsonb_typeof(p.data#>'{{native_text,dispatch}}')='object'))
              ))
              OR (t.status='PLAN' AND t.parent_id IS NULL AND EXISTS (
                 SELECT FROM public.task_attempts p WHERE p.task_id=t.id AND p.worker_id=$4
                   AND p.phase='PLAN' AND p.data->'native_plan_workflow'='true'::jsonb
                   AND (p.lease_token=t.lease_token AND p.status='CLAIMED' AND p.finished_at IS NULL
                        OR p.status='SUCCESS' AND p.finished_at IS NOT NULL AND t.plan IS NOT NULL)
              ))
            )), CASE WHEN t.status='CREATE' THEN ({QUEUED_CHAT_LINK}) END
         FROM public.tasks t JOIN public.agents a ON a.id=t.agent_id AND a.deleted_at IS NULL
         WHERE t.id=$1 AND t.deleted_at IS NULL AND (a.user_id=$2 OR $3)
         FOR NO KEY UPDATE OF t FOR SHARE OF a",
    );
    let (revision, active, queued_link): (i32, bool, Option<Uuid>) = sqlx::query_as(&query)
        .bind(task_id)
        .bind(user_id)
        .bind(manage_all)
        .bind(WORKER)
        .fetch_optional(&mut *transaction)
        .await?
        .ok_or(LaunchError::NotFound)?;
    if revision != expected_revision || !(active || queued_link.is_some()) {
        return Err(LaunchError::Conflict);
    }
    sqlx::query(
        "UPDATE public.tasks
         SET status='ERROR', paused=false, cancel_requested=(lease_token IS NOT NULL), next_attempt_at=NULL,
             last_error=$2, feedback=$2, updated_at=clock_timestamp(), updated_by=$3,
             revision=revision+1
         WHERE id=$1",
    )
    .bind(task_id)
    .bind(message)
    .bind(user_id)
    .execute(&mut *transaction)
    .await?;
    if let Some(link) = queued_link {
        let changed = sqlx::query(
            "UPDATE public.conversation_task_links SET notification_state='SKIPPED'
             WHERE id=$1 AND task_id=$2 AND notification_state='IDLE'
               AND notification_task_attempt_count=0 AND notification_message_id IS NULL
               AND notification_lease_token IS NULL AND notification_lease_expires_at IS NULL",
        )
        .bind(link)
        .bind(task_id)
        .execute(&mut *transaction)
        .await?;
        if changed.rows_affected() != 1 {
            return Err(LaunchError::Conflict);
        }
    }
    transaction.commit().await?;
    Ok(())
}
