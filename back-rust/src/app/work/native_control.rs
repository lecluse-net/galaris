use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::core::authorize;

use super::{
    native_read::Scope,
    native_text::{LaunchError, WORKER},
};

pub(super) async fn hold_waiting(
    tx: &mut Transaction<'_, Postgres>,
    scope: Scope,
    id: Uuid,
) -> Result<(), LaunchError> {
    let (paused, standalone): (bool, bool) = sqlx::query_as(
        "SELECT w.paused, COALESCE(w.lease_owner=$4 AND w.lease_token IS NULL AND NOT w.cancel_requested AND (
            (w.status='CREATE' AND w.attempt_count=0 AND w.parent_id IS NULL
             AND w.goal_id IS NULL AND w.messenger_connection_id IS NULL)
            OR (w.status='DISPATCH' AND w.attempt_count=1 AND w.data ? 'native_dispatch_wait')
            OR (w.status='DISPATCH' AND EXISTS (SELECT FROM public.work_attempts p
                 WHERE p.work_id=w.id AND p.attempt_number=w.attempt_count AND p.worker_id=$4
                 AND p.status='ERROR' AND p.finished_at IS NOT NULL
                 AND w.data#>'{native_retry,previous_attempt}'=to_jsonb(p.id)))
         ),false)
         FROM public.work w JOIN public.agents a ON a.id=w.agent_id AND a.deleted_at IS NULL
         WHERE w.id=$1 AND w.deleted_at IS NULL AND ($2 OR a.user_id=$3)
         FOR NO KEY UPDATE OF w FOR SHARE OF a",
    ).bind(id).bind(scope.global).bind(scope.user).bind(WORKER).fetch_optional(&mut **tx).await?
        .ok_or(LaunchError::NotFound)?;
    if !standalone {
        return Err(LaunchError::Conflict);
    }
    if !paused {
        sqlx::query("UPDATE public.work SET paused=true,updated_at=clock_timestamp(),updated_by=$2,
           revision=revision+1,data=COALESCE(data,'{}') || '{\"pause_reasons\":[\"user\"]}'::jsonb WHERE id=$1")
           .bind(id).bind(scope.user).execute(&mut **tx).await?;
    }
    Ok(())
}

/// Return the already recorded decision, waking only its pending successor.
/// The caller has already locked this Work and checked management scope.
pub(super) async fn release_dispatch(
    tx: &mut Transaction<'_, Postgres>,
    id: Uuid,
    user: i32,
) -> Result<Option<Uuid>, LaunchError> {
    let inference = sqlx::query_scalar::<_, Uuid>(
        "SELECT (a.data#>>'{native_text,inference_id}')::uuid
         FROM public.work w JOIN public.work_attempts a ON a.work_id=w.id AND a.attempt_number=w.attempt_count
         WHERE w.id=$1 AND w.status='DISPATCH' AND w.lease_owner=$2 AND w.lease_token IS NULL
           AND NOT w.cancel_requested AND w.deleted_at IS NULL
           AND (NOT w.paused OR w.data->'pause_reasons'='[\"user\"]')
           AND a.worker_id=$2 AND a.finished_at IS NOT NULL
           AND ((w.attempt_count=1 AND w.data->'native_dispatch_wait'=to_jsonb(a.id)
                 AND a.phase='CREATE' AND a.status='SUCCESS')
             OR (w.attempt_count>=2 AND w.data#>'{native_retry,previous_attempt}'=to_jsonb(a.id)
                 AND a.phase='DISPATCH' AND a.status='ERROR'))
           AND pg_input_is_valid(a.data#>>'{native_text,inference_id}','uuid')",
    )
    .bind(id)
    .bind(WORKER)
    .fetch_optional(&mut **tx)
    .await?;
    if inference.is_some() {
        sqlx::query("UPDATE public.work SET paused=false,data=data-'pause_reasons',next_attempt_at=clock_timestamp(),
             updated_by=$2,updated_at=clock_timestamp(),revision=revision+CASE WHEN paused THEN 1 ELSE 0 END WHERE id=$1")
            .bind(id).bind(user).execute(&mut **tx).await?;
    }
    Ok(inference)
}

/// Correlated to the already scoped Work (alias `t`). The accepted Chat
/// command proves ownership before a Work attempt exists. A terminal Work
/// keeps that historical source and, when delivered, its exact output receipt.
pub(super) const QUEUED_CHAT_LINK: &str = r#"
    SELECT l.id FROM public.conversation_work_links l
    JOIN public.conversation_rounds r ON r.id=l.round_id
    JOIN public.conversation_round_attempts prepared ON prepared.round_id=r.id
         AND prepared.attempt_number=r.attempt_count
         AND prepared.worker_id='rust-native-chat-work-objective'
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
    WHERE l.work_id=t.id AND l.action_key=t.data->>'conversation_action_key'
      AND l.action_key ~ '^direct-submit:[0-9a-f]{32}$'
      AND l.notification_lease_token IS NULL AND l.notification_lease_expires_at IS NULL
      AND l.notification_work_attempt_count=0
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
                          'conversation_round_id',r.id,'conversation_work_link_id',l.id,
                          'work_id',t.id,'work_attempt_count',0,'sender_agent_id',t.agent_id)
                ))
           ))
      )
      AND t.lease_owner='rust-task-text' AND t.attempt_count=0
      AND t.lease_token IS NULL AND t.lease_expires_at IS NULL AND NOT t.cancel_requested
      AND t.plan IS NULL AND t.execution_result IS NULL AND t.dispatch_result IS NULL
      AND t.parent_id IS NULL AND t.source_work_id IS NULL AND t.goal_id IS NULL
      AND t.requester_agent_id IS NULL AND t.requester_user_id=r.requester_user_id
      AND NOT EXISTS (SELECT FROM public.work_attempts p WHERE p.work_id=t.id)
      AND t.messenger_connection_id=c.id AND t.message_platform='internal' AND t.message_group_id=room.id::text
      AND t.data->>'origin'='conversation' AND t.data->'conversation_round_id'=to_jsonb(r.id)
      AND t.data->'message_id'=to_jsonb(input.id)
      AND room.kind='direct' AND room.conversation_type='text' AND r.voice_session_id IS NULL
      AND r.status='SUCCEEDED' AND r.delivery_state='DELIVERED' AND r.effect_started
      AND r.finished_at IS NOT NULL AND r.lease_token IS NULL AND r.lease_expires_at IS NULL
      AND r.execution_result#>'{metadata,deterministic_control}'='true'::jsonb
      AND i.request->>'purpose'='conversation.work_objective'
      AND i.request->'run_id'=to_jsonb(r.id) AND i.request->'agent_id'=to_jsonb(t.agent_id)
      AND i.authority->>'source_kind'='conversation'
      AND i.authority->>'source_id'='round:' || r.id::text || ':attempt:' || prepared.id::text
      AND i.authority->'conversation_input_id'=to_jsonb(input.id)
      AND i.authority#>>'{origin_claim,kind}'='work_objective'
      AND i.authority#>'{origin_claim,input_id}'=to_jsonb(input.id)
      AND i.authority#>'{origin_claim,round,round_id}'=to_jsonb(r.id)
      AND i.authority#>'{origin_claim,round,attempt_id}'=to_jsonb(prepared.id)
      AND i.authority#>'{origin_claim,round,lease_token}'=to_jsonb(prepared.lease_token)
      AND i.authority#>'{origin_claim,round,agent_id}'=to_jsonb(t.agent_id)
      AND jsonb_typeof(i.authority#>'{origin_claim,role_id}') IN ('number','null')
"#;

/// Record the public cancellation while the current native attempt still owns
/// the work, or before an admitted Chat Work has acquired its first lease.
pub(super) async fn cancel(
    pool: &PgPool,
    work_id: Uuid,
    user_id: i32,
    role_id: Option<i32>,
    expected_revision: i32,
    message: &str,
) -> Result<(), LaunchError> {
    let mut transaction = pool.begin().await?;
    if !authorize::lock_any(&mut transaction, user_id, role_id, &["WORK_EDIT"]).await? {
        return Err(LaunchError::Forbidden);
    }
    let manage_all =
        authorize::lock_any(&mut transaction, user_id, role_id, &["AGENT_MANAGE_ALL"]).await?;
    let query = format!(
        "SELECT t.revision, (
            NOT t.cancel_requested AND t.lease_owner IS NOT DISTINCT FROM $4
            AND (
              (t.status IN ('CREATE','EXEC') AND EXISTS (
                 SELECT FROM public.work_attempts p WHERE p.work_id=t.id AND p.worker_id=$4
                   AND p.lease_token=t.lease_token AND p.status='CLAIMED' AND p.finished_at IS NULL
                   AND (t.status='EXEC' OR
                        (p.phase='CREATE' AND jsonb_typeof(p.data#>'{{native_text,dispatch}}')='object'))
              ))
              OR (t.status='PLAN' AND t.parent_id IS NULL AND EXISTS (
                 SELECT FROM public.work_attempts p WHERE p.work_id=t.id AND p.worker_id=$4
                   AND p.phase='PLAN' AND p.data->'native_plan_workflow'='true'::jsonb
                   AND (p.lease_token=t.lease_token AND p.status='CLAIMED' AND p.finished_at IS NULL
                        OR p.status='SUCCESS' AND p.finished_at IS NOT NULL AND t.plan IS NOT NULL)
              ))
              OR (t.status='DISPATCH' AND t.lease_token IS NULL AND t.attempt_count=1 AND EXISTS (
                 SELECT FROM public.work_attempts p WHERE p.work_id=t.id AND p.worker_id=$4
                   AND p.id::text=t.data->>'native_dispatch_wait' AND p.phase='CREATE'
                   AND p.status='SUCCESS' AND p.finished_at IS NOT NULL
              ))
              OR (t.status='DISPATCH' AND t.lease_token IS NULL AND EXISTS (
                 SELECT FROM public.work_attempts p WHERE p.work_id=t.id AND p.worker_id=$4
                   AND p.attempt_number=t.attempt_count AND p.status='ERROR' AND p.finished_at IS NOT NULL
                   AND t.data#>'{{native_retry,previous_attempt}}'=to_jsonb(p.id)
              ))
            )), CASE WHEN t.status='CREATE' THEN ({QUEUED_CHAT_LINK}) END
         FROM public.work t JOIN public.agents a ON a.id=t.agent_id AND a.deleted_at IS NULL
         WHERE t.id=$1 AND t.deleted_at IS NULL AND (a.user_id=$2 OR $3)
         FOR NO KEY UPDATE OF t FOR SHARE OF a",
    );
    let (revision, active, queued_link): (i32, bool, Option<Uuid>) = sqlx::query_as(&query)
        .bind(work_id)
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
        "UPDATE public.work
         SET status='ERROR', paused=false, cancel_requested=(lease_token IS NOT NULL), next_attempt_at=NULL,
             last_error=$2, feedback=$2, updated_at=clock_timestamp(), updated_by=$3,
             revision=revision+1,data=(data-'native_dispatch_wait'-'native_retry'-'pause_reasons') ||
               CASE WHEN status='DISPATCH' AND lease_token IS NULL AND goal_id IS NOT NULL
                          AND data ? 'native_goal_admission' AND data ? 'native_dispatch_wait'
                    THEN jsonb_build_object('native_goal_terminal_after_dispatch',jsonb_build_object(
                         'attempt_id',data->'native_dispatch_wait','status','cancelled','finished_at',clock_timestamp()))
                    ELSE '{}'::jsonb END,
             lease_owner=CASE WHEN data ? 'native_retry' THEN NULL ELSE lease_owner END
         WHERE id=$1",
    )
    .bind(work_id)
    .bind(message)
    .bind(user_id)
    .execute(&mut *transaction)
    .await?;
    // A deferred dispatcher already has an immutable successful attempt. A
    // cancellation suppresses its exact Chat notification without editing it.
    sqlx::query("UPDATE public.conversation_work_links l SET notification_state='SKIPPED',notification_work_attempt_count=1
        FROM public.work_attempts a WHERE a.work_id=$1 AND a.attempt_number=1 AND a.phase='CREATE'
          AND a.status='SUCCESS' AND a.worker_id=$2 AND l.work_id=$1
          AND a.data->'native_chat_work_link'=to_jsonb(l.id) AND l.notification_state='IDLE'
          AND l.notification_message_id IS NULL AND l.notification_lease_token IS NULL
          AND l.notification_lease_expires_at IS NULL AND l.notification_work_attempt_count=0
          AND EXISTS (SELECT FROM public.work w WHERE w.id=$1 AND w.attempt_count=1 AND w.lease_token IS NULL)")
        .bind(work_id).bind(WORKER).execute(&mut *transaction).await?;
    if let Some(link) = queued_link {
        let changed = sqlx::query(
            "UPDATE public.conversation_work_links SET notification_state='SKIPPED'
             WHERE id=$1 AND work_id=$2 AND notification_state='IDLE'
               AND notification_work_attempt_count=0 AND notification_message_id IS NULL
               AND notification_lease_token IS NULL AND notification_lease_expires_at IS NULL",
        )
        .bind(link)
        .bind(work_id)
        .execute(&mut *transaction)
        .await?;
        if changed.rows_affected() != 1 {
            return Err(LaunchError::Conflict);
        }
    }
    transaction.commit().await?;
    Ok(())
}

/// Revoke execution authority without waiting for the worker or a trace writer.
/// A terminal Work outcome and completed attempts are not rewritten.
pub(super) async fn force_terminate(
    tx: &mut Transaction<'_, Postgres>,
    scope: Scope,
    work_id: Uuid,
    reason: &str,
) -> Result<bool, LaunchError> {
    let query = format!(
        r#"SELECT t.lease_token,
              CASE WHEN t.lease_owner=$4 AND t.status IN ('CREATE','ERROR')
                    AND t.lease_token IS NULL AND t.attempt_count=0
                   THEN ({QUEUED_CHAT_LINK}) END,
              COALESCE(t.lease_owner=$4 AND EXISTS(
                  SELECT FROM public.work_attempts p
                  WHERE p.work_id=COALESCE(t.parent_id,t.id)
                    AND p.worker_id=$4 AND p.phase='PLAN'
                    AND COALESCE(p.data#>>'{{agent_run,work_step}}',
                                 p.data#>>'{{agent_run,task_step}}')='planning'
                    AND (
                        (t.parent_id IS NULL AND t.plan IS NULL AND t.status IN ('PLAN','ERROR')
                         AND p.attempt_number=t.attempt_count
                         AND p.data->'native_plan_workflow'='true'::jsonb)
                      OR (p.status='SUCCESS' AND p.finished_at IS NOT NULL
                         AND p.data#>>'{{native_plan_publication,schema_version}}'=$5
                         AND COALESCE(p.data#>>'{{native_plan_publication,evidence,work_id}}',
                                      p.data#>>'{{native_plan_publication,evidence,task_id}}')=p.work_id::text
                         AND p.data#>'{{native_plan_publication,evidence,attempt_id}}'=to_jsonb(p.id)
                         AND p.data#>'{{native_plan_publication,evidence,lease_token}}'=to_jsonb(p.lease_token)
                         AND p.data#>'{{native_plan_publication,evidence,run_id}}'=p.data#>'{{agent_run,request_run_id}}'
                         AND p.data#>'{{native_plan_publication,evidence,inference_id}}'=p.data#>'{{agent_run,planning_inference_id}}'
                         AND (t.parent_id IS NULL AND t.plan IS NOT NULL
                              OR p.data#>'{{native_plan_publication,children}}' @> jsonb_build_array(t.id)))
                    )
              ),false)
         FROM public.work t JOIN public.agents a ON a.id=t.agent_id AND a.deleted_at IS NULL
         WHERE t.id=$1 AND t.deleted_at IS NULL AND ($2 OR a.user_id=$3)
         FOR NO KEY UPDATE OF t FOR SHARE OF a"#,
    );
    let (lease, queued_link, keep_native_owner): (Option<Uuid>, Option<Uuid>, bool) =
        sqlx::query_as(&query)
            .bind(work_id)
            .bind(scope.global)
            .bind(scope.user)
            .bind(WORKER)
            .bind(super::native_plan::RECEIPT_VERSION)
            .fetch_optional(&mut **tx)
            .await?
            .ok_or(LaunchError::NotFound)?;
    if let Some(lease) = lease {
        sqlx::query(
            r#"UPDATE public.work_attempts SET status='CANCELLED',finished_at=clock_timestamp(),
                   retryable=false,error=$3,
                   data=CASE WHEN data IS NULL OR jsonb_typeof(data)='object'
                             THEN COALESCE(data,'{}') || '{"force_terminated":true}'::jsonb
                             ELSE data END
               WHERE work_id=$1 AND lease_token=$2 AND finished_at IS NULL"#,
        )
        .bind(work_id)
        .bind(lease)
        .bind(reason)
        .execute(&mut **tx)
        .await?;
    }
    let changed = sqlx::query(
        "UPDATE public.work
         SET status=CASE WHEN status IN ('SUCCESS','ERROR') THEN status ELSE 'ERROR' END,
             last_error=CASE WHEN status IN ('SUCCESS','ERROR') THEN last_error ELSE $2 END,
             feedback=CASE WHEN status IN ('SUCCESS','ERROR') THEN feedback ELSE $2 END,
             lease_owner=CASE WHEN $3 THEN lease_owner END,
             lease_token=NULL,lease_expires_at=NULL,cancel_requested=false,next_attempt_at=NULL,
             paused=false,data=CASE WHEN jsonb_typeof(data)='object' THEN data-'pause_reasons'-'native_retry' ELSE data END,
             updated_by=$4,updated_at=clock_timestamp(),revision=revision+1
         WHERE id=$1 AND (status NOT IN ('SUCCESS','ERROR') OR lease_token IS NOT NULL
               OR lease_expires_at IS NOT NULL OR (lease_owner IS NOT NULL AND NOT $3)
               OR cancel_requested OR next_attempt_at IS NOT NULL OR paused
               OR (jsonb_typeof(data)='object' AND data ? 'pause_reasons'))",
    )
    .bind(work_id)
    .bind(reason)
    .bind(keep_native_owner || queued_link.is_some())
    .bind(scope.user)
    .execute(&mut **tx)
    .await?
    .rows_affected() != 0;
    if let Some(link) = queued_link {
        // An admitted Chat Work that never ran has no attempt to notify.
        sqlx::query(
            "UPDATE public.conversation_work_links SET notification_state='SKIPPED'
             WHERE id=$1 AND work_id=$2 AND notification_state='IDLE'
               AND notification_work_attempt_count=0 AND notification_message_id IS NULL
               AND notification_lease_token IS NULL AND notification_lease_expires_at IS NULL",
        )
        .bind(link)
        .bind(work_id)
        .execute(&mut **tx)
        .await?;
    }
    Ok(changed)
}
