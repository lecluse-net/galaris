use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::app::inference::contracts::InferenceError;

use super::{
    native_read::Scope,
    native_text::{LaunchError, WORKER},
};

/// Publish the owner's revision and the Work invalidation in the same
/// transaction, regardless of which API or tool issued the command.
pub(super) async fn changed(
    db: &mut sqlx::PgConnection,
    id: Uuid,
) -> Result<(), InferenceError> {
    changed_with_wake(db, id, None).await
}

pub(super) async fn changed_with_wake(
    db: &mut sqlx::PgConnection,
    id: Uuid,
    wake: Option<&str>,
) -> Result<(), InferenceError> {
    crate::app::inference::store::profile_controls::work_changed(db, id).await?;
    match wake {
        Some(wake) => super::control::publish_with_wake(db, id, "task.update", wake).await,
        None => super::control::publish(db, id).await,
    }.map_err(|_| InferenceError::Storage)
}

/// Intersect the inference state with the currently owned Work phase.
/// Only an active generation or a scheduler-owned wait can be held.
#[cfg(test)]
pub(crate) async fn execution_controls(
    tx: &mut Transaction<'_, Postgres>,
    inference: Uuid,
) -> Result<(bool, bool), sqlx::Error> {
    let Some((id, running, hold, stop)) = sqlx::query_as::<_, (Uuid, bool, bool, bool)>(
        "SELECT w.id, w.status='EXEC',
              CASE WHEN w.status='EXEC' THEN
                   coalesce(i.authority#>'{approval_batch,settled}'='false'::jsonb,false)
                   AND NOT w.paused
              ELSE p.status IN ('WAITING_APPROVAL','WAITING_CHILDREN','CANCELLED','ERROR')
                   AND w.paused END,
              w.status='EXEC' OR p.status IN ('WAITING_APPROVAL','CANCELLED','ERROR')
                OR (p.status='SUCCESS' AND p.data ? 'native_input')
         FROM public.llm_inferences i
         JOIN public.work w ON w.id=(i.request#>>'{origin,work_id}')::uuid
         JOIN public.work_attempts p ON p.work_id=w.id AND w.attempt_count=p.attempt_number
             AND ((p.id=(i.request#>>'{origin,attempt_id}')::uuid
                   AND p.data#>'{native_text,inference_id}'=to_jsonb(i.id))
               OR (w.status='EXEC' AND i.authority#>>'{origin_claim,claim,driver}'='openai_messages'
                   AND p.data#>'{agent_run,request_run_id}'=to_jsonb(i.id)
                   AND p.data#>'{native_external,attempt_id}'=i.request#>'{origin,attempt_id}'
                   AND p.data#>'{native_external,lease_token}'=i.authority#>'{origin_claim,lease_token}'))
         WHERE i.id=$1 AND i.request->>'purpose'='agent.exec'
           AND NOT w.cancel_requested AND w.deleted_at IS NULL
           AND p.worker_id=$2 AND p.phase='DISPATCH' AND w.lease_owner=$2
           AND ((w.status='EXEC' AND p.status='CLAIMED' AND p.lease_token=w.lease_token
                AND p.finished_at IS NULL)
             OR (w.status='DISPATCH' AND w.lease_token IS NULL AND p.finished_at IS NOT NULL))",
    )
    .bind(inference)
    .bind(WORKER)
    .fetch_optional(&mut **tx)
    .await?
    else {
        return Ok((false, false));
    };
    let hold = hold
        || (running
            && super::native_recovery::hold_target(tx, id, false)
                .await?
                .is_some());
    Ok((hold, stop))
}

/// Keep execution controls on the same transitions as the native Work API.
/// The caller checks the inference revision under the owner lock. Recheck
/// the current attempt here so an older inference can never control a retry.
#[cfg(test)]
pub(crate) async fn control_execution(
    tx: &mut Transaction<'_, Postgres>,
    actor: &crate::core::user::Actor,
    inference: Uuid,
    action: &str,
) -> Result<(), LaunchError> {
    let user = actor.user.id;
    let scope = Scope::lock(tx, user, actor.role_id, &["WORK_EDIT"])
        .await?
        .ok_or(LaunchError::Forbidden)?;
    let global = scope.global;
    let (id, revision, paused): (Uuid, i32, bool) = sqlx::query_as(
        "SELECT w.id, w.revision, w.paused
         FROM public.llm_inferences i
         JOIN public.work w ON w.id=(i.request#>>'{origin,work_id}')::uuid
         JOIN public.work_attempts p ON p.work_id=w.id AND w.attempt_count=p.attempt_number
             AND ((p.id=(i.request#>>'{origin,attempt_id}')::uuid
                   AND p.data#>'{native_text,inference_id}'=to_jsonb(i.id))
               OR ($5 AND w.status='EXEC' AND p.lease_token=w.lease_token
                   AND p.status='CLAIMED' AND p.finished_at IS NULL
                   AND i.authority#>>'{origin_claim,claim,driver}'='openai_messages'
                   AND p.data#>'{agent_run,request_run_id}'=to_jsonb(i.id)
                   AND p.data#>'{native_external,attempt_id}'=i.request#>'{origin,attempt_id}'
                   AND p.data#>'{native_external,lease_token}'=i.authority#>'{origin_claim,lease_token}'))
         JOIN public.agents a ON a.id=w.agent_id AND a.deleted_at IS NULL
         WHERE i.id=$1 AND i.request ? 'run_file' AND i.request->>'purpose'='agent.exec'
           AND i.authority->>'source_kind'='work' AND i.authority->'source_id'=to_jsonb(w.id)
           AND i.authority#>'{origin_claim,claim,attempt_id}'=i.request#>'{origin,attempt_id}'
           AND i.requester_user_id=$2 AND (a.user_id=$2 OR $3) AND w.deleted_at IS NULL
           AND NOT w.cancel_requested AND w.status IN ('EXEC','DISPATCH')
           AND p.worker_id=$4 AND p.phase='DISPATCH'
         FOR NO KEY UPDATE OF w FOR SHARE OF a",
    )
    .bind(inference)
    .bind(user)
    .bind(global)
    .bind(WORKER)
    .bind(action == "stop")
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(LaunchError::Conflict)?;
    match action {
        "pause" => hold_waiting(tx, scope, id).await,
        "resume" if paused => {
            prepare_human_resume(tx, scope, id).await?;
            if release_dispatch(tx, id, user, actor.role_id).await? != Some(inference) {
                return Err(LaunchError::Conflict);
            }
            Ok(())
        }
        "stop" => cancel_in(tx, id, user, global, revision, "Cancelled by user.", false).await,
        _ => Err(LaunchError::Conflict),
    }
}

/// Human resume releases all manual holds. Canonicalize only manual
/// reasons under the HTTP actor's existing edit and ownership locks.
/// A failed admission rolls back this change with the rest of the action.
pub(super) async fn prepare_human_resume(
    tx: &mut Transaction<'_, Postgres>,
    scope: Scope,
    id: Uuid,
) -> Result<(), LaunchError> {
    let held: Option<serde_json::Value> = sqlx::query_scalar(
        "SELECT w.data->'pause_reasons' FROM public.work w
         JOIN public.agents a ON a.id=w.agent_id AND a.deleted_at IS NULL
         WHERE w.id=$1 AND w.deleted_at IS NULL AND (a.user_id=$2 OR $3)
           AND w.lease_owner=$4 AND w.lease_token IS NULL AND w.paused
           AND w.status IN ('CREATE','DISPATCH') AND NOT w.cancel_requested
           AND jsonb_typeof(w.data->'pause_reasons')='array'
         FOR NO KEY UPDATE OF w FOR SHARE OF a",
    )
    .bind(id)
    .bind(scope.user)
    .bind(scope.global)
    .bind(WORKER)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(serde_json::Value::Array(reasons)) = held else {
        return Ok(());
    };
    let mut retained = Vec::new();
    let mut agent_hold = false;
    for reason in reasons {
        if reason == "user" {
            continue;
        }
        if let Some((actor, root)) = reason
            .as_str()
            .and_then(|s| s.strip_prefix("agent:"))
            .and_then(|s| s.split_once(':'))
            && actor.parse::<i32>().is_ok_and(|id| id > 0)
            && Uuid::parse_str(root).is_ok()
        {
            agent_hold = true;
        } else {
            retained.push(reason);
        }
    }
    if agent_hold {
        retained.push(serde_json::json!("user"));
        sqlx::query("UPDATE public.work SET data=jsonb_set(data,'{pause_reasons}',$2) WHERE id=$1")
            .bind(id)
            .bind(serde_json::Value::Array(retained))
            .execute(&mut **tx)
            .await?;
    }
    Ok(())
}

pub(super) async fn hold_waiting(
    tx: &mut Transaction<'_, Postgres>,
    scope: Scope,
    id: Uuid,
) -> Result<(), LaunchError> {
    if queued_chat_hold(tx, scope, id, true).await? {
        return Ok(());
    }
    let (paused, standalone): (bool, bool) = sqlx::query_as(
        "SELECT w.paused, COALESCE(w.lease_owner=$4 AND w.lease_token IS NULL AND NOT w.cancel_requested AND (
            (w.status='CREATE' AND w.attempt_count=0 AND w.parent_id IS NULL
             AND w.goal_id IS NULL AND w.messenger_connection_id IS NULL)
            OR (w.status='DISPATCH' AND to_jsonb(w.attempt_count)=COALESCE(w.data->'native_dispatch_number','1'::jsonb) AND w.data ? 'native_dispatch_wait')
            OR (w.status='DISPATCH' AND EXISTS (SELECT FROM public.work_attempts p
                 WHERE p.work_id=w.id AND p.attempt_number=w.attempt_count AND p.worker_id=$4
                 AND (p.status='ERROR' OR (p.status='CANCELLED' AND p.data ? 'native_pause_by')) AND p.finished_at IS NOT NULL
                 AND w.data#>'{native_retry,previous_attempt}'=to_jsonb(p.id)))
         ),false)
         FROM public.work w JOIN public.agents a ON a.id=w.agent_id AND a.deleted_at IS NULL
         WHERE w.id=$1 AND w.deleted_at IS NULL AND ($2 OR a.user_id=$3)
         FOR NO KEY UPDATE OF w FOR SHARE OF a",
    ).bind(id).bind(scope.global).bind(scope.user).bind(WORKER).fetch_optional(&mut **tx).await?
        .ok_or(LaunchError::NotFound)?;
    if paused && waiting_hold(tx, id, scope.user, true).await?.is_some() {
        return Ok(());
    }
    if !standalone && !super::native_recovery::hold_active(tx, id, scope.user, paused).await? {
        return Err(LaunchError::Conflict);
    }
    if !paused {
        sqlx::query("UPDATE public.work SET paused=true,updated_at=clock_timestamp(),updated_by=$2,
           revision=revision+1,data=COALESCE(data,'{}') || '{\"pause_reasons\":[\"user\"]}'::jsonb WHERE id=$1")
           .bind(id).bind(scope.user).execute(&mut **tx).await?;
        changed(tx, id).await?;
    }
    Ok(())
}

/// User holds are independent of approval and child waits. Only the
/// scheduler can clear the underlying reason and admit another attempt.
async fn waiting_hold(
    tx: &mut Transaction<'_, Postgres>,
    id: Uuid,
    user: i32,
    hold: bool,
) -> Result<Option<Uuid>, LaunchError> {
    // The caller holds the Work lock. A replay must not invalidate an
    // outstanding revision or publish a second update.
    let waiting: Option<(Uuid, bool)> = sqlx::query_as(
        r#"SELECT CASE WHEN a.data ? 'native_external' THEN a.id
                       ELSE (a.data#>>'{native_text,inference_id}')::uuid END,
                  (w.data->'pause_reasons') ? 'user'
           FROM public.work w JOIN public.work_attempts a ON a.work_id=w.id
           WHERE w.id=$1 AND w.status='DISPATCH' AND w.paused AND w.lease_owner=$2
             AND NOT w.cancel_requested AND w.deleted_at IS NULL AND w.lease_token IS NULL
             AND (w.data->'pause_reasons' IN ('["approval","user"]'::jsonb,'["child","user"]'::jsonb)
                  OR ($3 AND w.data->'pause_reasons' IN ('["approval"]'::jsonb,'["child"]'::jsonb)))
             AND a.attempt_number=w.attempt_count AND a.worker_id=$2
             AND a.finished_at IS NOT NULL AND a.phase='DISPATCH'
             AND ((w.data#>>'{pause_reasons,0}'='approval' AND a.status='WAITING_APPROVAL' AND (
                  (w.data#>'{native_retry,previous_attempt}'=to_jsonb(a.id)
                   AND w.data->'authorization_requests'=jsonb_build_array(a.data#>'{native_wait,request_id}')
                   AND pg_input_is_valid(a.data#>>'{native_text,inference_id}','uuid'))
                  OR (a.data ? 'native_external' AND a.data ? 'native_runtime_grant'
                   AND w.data->'authorization_requests'=a.data->'native_runtime_wait')))
               OR (w.data#>>'{pause_reasons,0}'='child' AND a.status='WAITING_CHILDREN'
                   AND (a.data ? 'native_external' OR a.data ? 'native_text') AND a.data ? 'native_children'
                   AND w.execution_result=a.data->'native_child_result'))
           FOR SHARE OF a"#,
    )
    .bind(id)
    .bind(WORKER)
    .bind(hold)
    .fetch_optional(&mut **tx)
    .await?;
    let Some((inference, held)) = waiting else {
        return Ok(None);
    };
    if held != hold {
        sqlx::query(
            "UPDATE public.work SET data=jsonb_set(data,'{pause_reasons}',
                CASE WHEN $3 THEN jsonb_build_array(data#>'{pause_reasons,0}','user'::text)
                     ELSE jsonb_build_array(data#>'{pause_reasons,0}') END),
              next_attempt_at=NULL, updated_by=$2,updated_at=clock_timestamp(),revision=revision+1
             WHERE id=$1",
        )
        .bind(id)
        .bind(user)
        .bind(hold)
        .execute(&mut **tx)
        .await?;
        changed(tx, id).await?;
    }
    Ok(Some(inference))
}

/// Return the already recorded decision, waking only its pending successor.
/// The caller has already locked this Work and checked management scope.
pub(super) async fn release_dispatch(
    tx: &mut Transaction<'_, Postgres>,
    id: Uuid,
    user: i32,
    role_id: Option<i32>,
) -> Result<Option<Uuid>, LaunchError> {
    if let Some(inference) = waiting_hold(tx, id, user, false).await? {
        return Ok(Some(inference));
    }
    let inference = sqlx::query_as::<_, (Uuid, bool)>(
        "SELECT (a.data#>>'{native_text,inference_id}')::uuid, w.paused
         FROM public.work w JOIN public.work_attempts a ON a.work_id=w.id AND a.attempt_number=w.attempt_count
         WHERE w.id=$1 AND w.status='DISPATCH' AND w.lease_owner=$2 AND w.lease_token IS NULL
           AND NOT w.cancel_requested AND w.deleted_at IS NULL
           AND (NOT w.paused OR w.data->'pause_reasons'='[\"user\"]')
           AND a.worker_id=$2 AND a.finished_at IS NOT NULL
           AND ((to_jsonb(w.attempt_count)=COALESCE(w.data->'native_dispatch_number','1'::jsonb) AND w.data->'native_dispatch_wait'=to_jsonb(a.id)
                 AND a.phase='CREATE' AND a.status='SUCCESS')
             OR (w.attempt_count>=2 AND w.data#>'{native_retry,previous_attempt}'=to_jsonb(a.id)
                 AND a.phase='DISPATCH' AND (a.status='ERROR' OR (a.status='CANCELLED' AND a.data ? 'native_pause_by'))))
           AND pg_input_is_valid(a.data#>>'{native_text,inference_id}','uuid')",
    )
    .bind(id)
    .bind(WORKER)
    .fetch_optional(&mut **tx)
    .await?;
    if let Some((_, paused)) = inference {
        if paused {
            super::native_text::retry::prepare_resume(tx, id, user, role_id).await?;
        }
        let updated = sqlx::query(
            "UPDATE public.work SET paused=false,data=data-'pause_reasons',next_attempt_at=clock_timestamp(),
             updated_by=$2,updated_at=clock_timestamp(),revision=revision+CASE WHEN paused THEN 1 ELSE 0 END
             WHERE id=$1 AND (paused OR next_attempt_at IS NULL OR next_attempt_at>clock_timestamp())",
        )
        .bind(id)
        .bind(user)
        .execute(&mut **tx)
        .await?;
        if paused {
            changed(tx, id).await?;
        } else if updated.rows_affected() != 0 {
            crate::core::websocket::notify(tx, "work.wake", None, serde_json::Value::Null).await?;
        }
    }
    Ok(inference.map(|(id, _)| id))
}

/// Correlated to the already scoped Work (alias `t`). The accepted Chat
/// command proves ownership before a Work attempt exists. A terminal Work
/// keeps that historical source and, when delivered, its exact output receipt.
pub(super) const QUEUED_CHAT_LINK: &str = r#"
    SELECT l.id FROM public.conversation_work_links l
    JOIN public.conversation_rounds r ON r.id=l.round_id
    JOIN public.conversation_round_attempts prepared ON prepared.round_id=r.id
         AND prepared.attempt_number=r.attempt_count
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
         -- The model prepares the objective. The command handler writes
         -- its own acknowledgement and binds it to the newly created Work.
         AND CASE WHEN i.request ? 'run_file' AND prepared.worker_id='rust-native-chat-work-objective'
              AND i.request->>'purpose'='conversation.work_objective'
              AND NOT (r.execution_result ? 'native_result') THEN
               r.execution_result->'success'='true'::jsonb
               AND r.execution_result->'tools_used'='["work_run"]'::jsonb
               AND r.execution_result#>>'{messages,0,tool_name}'='work_run'
               AND r.execution_result#>'{messages,0,success}'='true'::jsonb
               AND r.execution_result#>>'{messages,0,content}'='Work admission completed: created=True, work=galaris://work/'||t.id::text
               AND ack.text=r.execution_result->>'result'
             WHEN i.request ? 'run_file' THEN
               r.execution_result#>'{native_result,inference}'=to_jsonb(i.id)
               AND r.execution_result#>'{native_result,attempt}'=to_jsonb(settled.id)
               AND r.execution_result#>'{native_result,digest}'=settled.result->'run_file'
               AND r.execution_result#>>'{native_result,answer_hash}'=encode(sha256(convert_to(ack.text,'UTF8')),'hex')
             ELSE ack.text=r.execution_result->>'result' END
    WHERE l.work_id=t.id AND l.action_key=t.data->>'conversation_action_key'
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
      AND t.parent_id IS NULL AND (t.source_work_id IS NULL OR (starts_with(l.action_key,'replace:')
          AND t.data#>>'{_replacement,state}'='confirmed' AND t.data#>>'{_replacement,action_key}'=l.action_key))
      AND t.goal_id IS NULL
      AND t.requester_agent_id IS NULL AND t.requester_user_id=r.requester_user_id
      AND NOT EXISTS (SELECT FROM public.work_attempts p WHERE p.work_id=t.id)
      AND t.messenger_connection_id=c.id AND t.message_platform='internal' AND t.message_group_id=room.id::text
      AND t.topic_id IS NOT DISTINCT FROM r.topic_id
      AND t.data->>'origin'='conversation' AND t.data->'conversation_round_id'=to_jsonb(r.id)
      AND t.data->'message_id'=to_jsonb(input.id)
      AND room.kind='direct' AND room.conversation_type='text' AND r.voice_session_id IS NULL
      AND r.status='SUCCEEDED' AND r.delivery_state='DELIVERED' AND r.effect_started
      AND r.finished_at IS NOT NULL AND r.lease_token IS NULL AND r.lease_expires_at IS NULL
      AND i.request->'run_id'=to_jsonb(r.id) AND i.request->'agent_id'=to_jsonb(t.agent_id)
      AND i.authority->>'source_kind'='conversation'
      AND i.authority->>'source_id'='round:' || r.id::text || ':attempt:' || prepared.id::text
      AND i.authority->'conversation_input_id'=to_jsonb(input.id)
      AND ((prepared.worker_id='rust-native-chat-work-objective'
      AND l.action_key ~ '^direct-submit:[0-9a-f]{32}$'
      AND r.execution_result#>'{metadata,deterministic_control}'='true'::jsonb
      AND i.request->>'purpose'='conversation.work_objective'
      AND i.authority#>>'{origin_claim,kind}'='work_objective'
      AND i.authority#>'{origin_claim,input_id}'=to_jsonb(input.id)
      AND i.authority#>'{origin_claim,round,round_id}'=to_jsonb(r.id)
      AND i.authority#>'{origin_claim,round,attempt_id}'=to_jsonb(prepared.id)
      AND i.authority#>'{origin_claim,round,lease_token}'=to_jsonb(prepared.lease_token)
      AND i.authority#>'{origin_claim,round,agent_id}'=to_jsonb(t.agent_id)
      AND jsonb_typeof(i.authority#>'{origin_claim,role_id}') IN ('number','null'))
      OR (prepared.worker_id='rust-native-chat' AND l.action_key ~ '^(submit|replace):[0-9a-f]{32}$'
          AND i.request->>'purpose'='conversation.text' AND i.authority#>>'{origin_claim,kind}'='round'
          AND i.authority#>'{origin_claim,round_id}'=to_jsonb(r.id)
          AND i.authority#>'{origin_claim,attempt_id}'=to_jsonb(prepared.id)
          AND i.authority#>'{origin_claim,lease_token}'=to_jsonb(prepared.lease_token)
          AND i.authority#>'{origin_claim,agent_id}'=to_jsonb(t.agent_id)
          AND prepared.inference_admission->'native_effect'='true'::jsonb
          AND prepared.inference_admission->'native_submissions'->(t.id::text)=t.data#>'{native_chat_submission,operation}'
          AND t.data#>>'{native_chat_submission,source_digest}'=encode(sha256(convert_to(input.text,'UTF8')),'hex')
          AND t.data#>>'{native_chat_submission,label}'=t.label
          AND t.data#>>'{native_chat_submission,route}' IS NOT DISTINCT FROM t.forced_route
          AND t.forced_effort IS NOT DISTINCT FROM (CASE WHEN t.forced_route='PLAN' THEN 'high' END)
      ))
"#;

/// Keep admission with the Chat queue. A manual hold changes neither the
/// accepted submission nor the link that owns the eventual notification.
pub(super) async fn queued_chat_hold(
    tx: &mut Transaction<'_, Postgres>,
    scope: Scope,
    id: Uuid,
    hold: bool,
) -> Result<bool, LaunchError> {
    let paused: Option<bool> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT t.paused FROM public.work t
         JOIN public.agents a ON a.id=t.agent_id AND a.deleted_at IS NULL
         WHERE t.id=$1 AND t.deleted_at IS NULL AND (a.user_id=$2 OR $3)
           AND t.status='CREATE' AND t.messenger_connection_id IS NOT NULL
           AND t.next_attempt_at IS NULL AND EXISTS ({QUEUED_CHAT_LINK})
           AND ((NOT t.paused AND NOT (t.data ? 'pause_reasons'))
             OR (t.paused AND t.data->'pause_reasons'='[\"user\"]'::jsonb))
         FOR NO KEY UPDATE OF t FOR SHARE OF a"
    )))
    .bind(id)
    .bind(scope.user)
    .bind(scope.global)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(paused) = paused else {
        return Ok(false);
    };
    if paused != hold {
        sqlx::query(
            "UPDATE public.work SET paused=$2,revision=revision+1,updated_by=$3,
             updated_at=clock_timestamp(),data=CASE WHEN $2
               THEN jsonb_set(data,'{pause_reasons}','[\"user\"]'::jsonb)
               ELSE data-'pause_reasons' END WHERE id=$1",
        )
        .bind(id)
        .bind(hold)
        .bind(scope.user)
        .execute(&mut **tx)
        .await?;
        if hold {
            super::control::publish(tx, id).await?;
        } else {
            super::control::publish_with_wake(tx, id, "task.update", "chat_work.wake").await?;
        }
    }
    Ok(true)
}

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
    let scope = Scope::lock(&mut transaction, user_id, role_id, &["WORK_EDIT"])
        .await?
        .ok_or(LaunchError::Forbidden)?;

    cancel_in(
        &mut transaction,
        work_id,
        user_id,
        scope.global,
        expected_revision,
        message,
        false,
    )
    .await?;
    transaction.commit().await?;
    Ok(())
}

/// The caller has either verified the HTTP role or the delegated Work scope.
/// Keep cancellation, approval invalidation and any tool receipt atomic.
pub(super) async fn cancel_in(
    transaction: &mut Transaction<'_, Postgres>,
    work_id: Uuid,
    user_id: i32,
    manage_all: bool,
    expected_revision: i32,
    message: &str,
    delegated: bool,
) -> Result<(), LaunchError> {
    let query = format!(
        "SELECT t.revision, (
            NOT t.cancel_requested AND t.lease_owner IS NOT DISTINCT FROM $4
            AND (
              ($5 AND t.status='CREATE' AND t.attempt_count=0 AND t.lease_token IS NULL
               AND t.parent_id IS NULL AND t.goal_id IS NULL AND t.messenger_connection_id IS NULL)
              OR (t.status IN ('CREATE','EXEC') AND EXISTS (
                 SELECT FROM public.work_attempts p WHERE p.work_id=t.id AND p.worker_id=$4
                   AND (p.lease_token=t.lease_token OR (t.lease_token IS NULL AND p.attempt_number=t.attempt_count
                       AND t.data->'parked_question'=p.data->'pending_question'))
                   AND p.status='CLAIMED' AND p.finished_at IS NULL
                   AND (t.status='EXEC' OR
                        (p.phase='CREATE' AND jsonb_typeof(p.data#>'{{native_text,dispatch}}')='object'))
              ))
              OR (t.status='PLAN' AND t.parent_id IS NULL AND EXISTS (
                 SELECT FROM public.work_attempts p WHERE p.work_id=t.id AND p.worker_id=$4
                   AND p.phase='PLAN' AND p.data->'native_plan_workflow'='true'::jsonb
                   AND (p.lease_token=t.lease_token AND p.status='CLAIMED' AND p.finished_at IS NULL
                        OR p.status='SUCCESS' AND p.finished_at IS NOT NULL AND t.plan IS NOT NULL)
              ))
              OR (t.status='PLAN' AND t.lease_token IS NULL AND t.paused AND t.plan IS NULL
                  AND EXISTS (
                 SELECT FROM public.work_attempts p JOIN public.messenger_interactions i
                   ON i.metadata->'native_dispatch_attempt'=to_jsonb(p.id)
                 WHERE p.work_id=t.id AND p.worker_id=$4 AND p.attempt_number=t.attempt_count
                   AND (p.phase='CREATE' OR p.phase='PLAN' AND p.data->'native_planner_question'=to_jsonb(i.id)) AND p.status='SUCCESS' AND p.finished_at IS NOT NULL
                   AND i.metadata->'work_id'=to_jsonb(t.id) AND t.data->'native_clarification'=to_jsonb(i.id)
                   AND i.kind='planner_clarification' AND i.status='PENDING'
              ))
              OR (t.status='DISPATCH' AND t.lease_token IS NULL
                  AND to_jsonb(t.attempt_count)=COALESCE(t.data->'native_dispatch_number','1'::jsonb) AND EXISTS (
                 SELECT FROM public.work_attempts p WHERE p.work_id=t.id AND p.worker_id=$4
                   AND p.id::text=t.data->>'native_dispatch_wait' AND p.phase='CREATE'
                   AND p.status='SUCCESS' AND p.finished_at IS NOT NULL
              ))
              OR (t.status='DISPATCH' AND t.lease_token IS NULL AND EXISTS (
                 SELECT FROM public.work_attempts p WHERE p.work_id=t.id AND p.worker_id=$4
                   AND p.attempt_number=t.attempt_count AND p.finished_at IS NOT NULL
                   AND ((p.status='SUCCESS' AND p.data ? 'native_input' AND t.data#>'{{input_request,key}}'=p.data->'native_input'
                        AND (t.data->'native_process_activity'='true' OR (t.goal_id IS NOT NULL AND t.data ? 'native_goal_admission'
                          AND p.data#>>'{{native_tools,effects,-1,tool_name}}'='goal_ask_referrer')))
                      OR ((p.status='ERROR' OR (p.status='CANCELLED' AND p.data ? 'native_pause_by')
                     OR (p.status='WAITING_APPROVAL' AND p.data ? 'native_wait'
                       AND (NOT t.paused OR t.data->'authorization_requests'=jsonb_build_array(p.data#>'{{native_wait,request_id}}'))))
                   AND t.data#>'{{native_retry,previous_attempt}}'=to_jsonb(p.id)))
              ))
            )), CASE WHEN t.status='CREATE' THEN ({QUEUED_CHAT_LINK}) END
         FROM public.work t JOIN public.agents a ON a.id=t.agent_id AND a.deleted_at IS NULL
         WHERE t.id=$1 AND t.deleted_at IS NULL AND (a.user_id=$2 OR $3)
         FOR NO KEY UPDATE OF t FOR SHARE OF a",
    );
    let (revision, active, queued_link): (i32, bool, Option<Uuid>) = sqlx::query_as(sqlx::AssertSqlSafe(query.as_str()))
        .bind(work_id)
        .bind(user_id)
        .bind(manage_all)
        .bind(WORKER)
        .bind(delegated)
        .fetch_optional(&mut **transaction)
        .await?
        .ok_or(LaunchError::NotFound)?;
    if revision != expected_revision || !(active || queued_link.is_some()) {
        return Err(LaunchError::Conflict);
    }
    cancel_question(transaction, work_id, message).await?;
    crate::app::mcp::native::invalidate_work(transaction, work_id).await?;
    sqlx::query(
        "UPDATE public.work
         SET status='ERROR', paused=false, cancel_requested=(lease_token IS NOT NULL), next_attempt_at=NULL,
             last_error=$2, feedback=$2, updated_at=clock_timestamp(), updated_by=$3,
             execution_result=CASE WHEN data ? 'native_retry' AND data ? 'authorization_requests' THEN NULL ELSE execution_result END,
             revision=revision+1,data=(data-ARRAY['native_dispatch_wait','native_retry','pause_reasons','authorization_requests',
                 'native_clarification','organization_clarification','clarification_deadline',
                 'clarification_interaction_id','clarification_questions']) ||
               CASE WHEN status='DISPATCH' AND lease_token IS NULL AND goal_id IS NOT NULL
                          AND data ? 'native_goal_admission' AND data ? 'native_dispatch_wait'
                    THEN jsonb_build_object('native_goal_terminal_after_dispatch',jsonb_build_object(
                         'attempt_id',data->'native_dispatch_wait','status','cancelled','finished_at',clock_timestamp()))
                    WHEN status='DISPATCH' AND lease_token IS NULL AND goal_id IS NOT NULL
                          AND data ? 'native_goal_admission' AND data#>>'{input_request,status}'='pending'
                    THEN jsonb_build_object('native_goal_terminal_after_dispatch',jsonb_build_object(
                         'attempt_id',(SELECT p.id FROM public.work_attempts p WHERE p.work_id=$1 AND p.data->'native_input'=work.data#>'{input_request,key}' AND p.attempt_number=work.attempt_count),
                         'status','cancelled','finished_at',clock_timestamp()))
                    ELSE '{}'::jsonb END,
             lease_owner=CASE WHEN data ? 'native_retry' THEN NULL ELSE lease_owner END
         WHERE id=$1",
    )
    .bind(work_id)
    .bind(message)
    .bind(user_id)
    .execute(&mut **transaction)
    .await?;
    // A deferred dispatcher already has an immutable successful attempt. A
    // cancellation suppresses its exact Chat notification without editing it.
    sqlx::query("UPDATE public.conversation_work_links l SET notification_state='SKIPPED',notification_work_attempt_count=a.attempt_number
        FROM public.work_attempts a WHERE a.work_id=$1 AND a.phase='CREATE'
          AND a.status='SUCCESS' AND a.worker_id=$2 AND l.work_id=$1
          AND a.data->'native_chat_work_link'=to_jsonb(l.id) AND l.notification_state='IDLE'
          AND l.notification_message_id IS NULL AND l.notification_lease_token IS NULL
          AND l.notification_lease_expires_at IS NULL AND l.notification_work_attempt_count=0
          AND EXISTS (SELECT FROM public.work w WHERE w.id=$1 AND w.attempt_count=a.attempt_number
           AND to_jsonb(w.attempt_count)=COALESCE(w.data->'native_dispatch_number','1'::jsonb) AND w.lease_token IS NULL)")
        .bind(work_id).bind(WORKER).execute(&mut **transaction).await?;
    if let Some(link) = queued_link {
        let changed = sqlx::query(
            "UPDATE public.conversation_work_links SET notification_state='SKIPPED'
             WHERE id=$1 AND work_id=$2 AND notification_state='IDLE'
               AND notification_work_attempt_count=0 AND notification_message_id IS NULL
               AND notification_lease_token IS NULL AND notification_lease_expires_at IS NULL",
        )
        .bind(link)
        .bind(work_id)
        .execute(&mut **transaction)
        .await?;
        if changed.rows_affected() != 1 {
            return Err(LaunchError::Conflict);
        }
    }

    cancel_external(transaction, work_id).await?;
    changed(transaction, work_id).await?;
    Ok(())
}

/// Revoke execution authority without waiting for the worker or a trace writer.
/// A terminal Work outcome and completed attempts are not rewritten.
pub(super) async fn force_terminate(
    tx: &mut Transaction<'_, Postgres>,
    scope: Scope,
    work_id: Uuid,
    reason: &str,
) -> Result<Option<Stop>, LaunchError> {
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
        sqlx::query_as(sqlx::AssertSqlSafe(query.as_str()))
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
                             THEN (CASE WHEN data ? 'native_runtime_grant' AND data ? 'agent_checkpoint'
                                   THEN jsonb_set(data,'{agent_checkpoint,status}','"cancelled"'::jsonb) #- '{agent_checkpoint,data,run_context}'
                                   ELSE COALESCE(data,'{}') END) || '{"force_terminated":true}'::jsonb
                             ELSE data END
               WHERE work_id=$1 AND lease_token=$2 AND finished_at IS NULL"#,
        )
        .bind(work_id)
        .bind(lease)
        .bind(reason)
        .execute(&mut **tx)
        .await?;
    } else {
        // A parked attempt has surrendered its lease. Erase the sealed
        // credential without rewriting the attempt's historical outcome.
        sqlx::query(r#"UPDATE public.work_attempts SET data=
            jsonb_set(data,'{agent_checkpoint,status}','"cancelled"'::jsonb) #- '{agent_checkpoint,data,run_context}'
            WHERE work_id=$1 AND status='WAITING_APPROVAL' AND data ? 'native_runtime_grant'
            AND data#>'{agent_checkpoint,data,run_context}' IS NOT NULL"#)
            .bind(work_id).execute(&mut **tx).await?;
    }
    cancel_question(tx, work_id, reason).await?;
    crate::app::mcp::native::invalidate_work(tx, work_id).await?;
    let stopped = sqlx::query_as::<_, Stop>(
        "UPDATE public.work
         SET status=CASE WHEN status IN ('SUCCESS','ERROR') THEN status ELSE 'ERROR' END,
             last_error=CASE WHEN status IN ('SUCCESS','ERROR') THEN last_error ELSE $2 END,
             feedback=CASE WHEN status IN ('SUCCESS','ERROR') THEN feedback ELSE $2 END,
             lease_owner=CASE WHEN $3 THEN lease_owner END,
             lease_token=NULL,lease_expires_at=NULL,cancel_requested=false,next_attempt_at=NULL,
             execution_result=CASE WHEN status='DISPATCH' AND (execution_result ? 'native_parked'
                 OR (data ? 'authorization_requests' AND (data ? 'native_retry' OR execution_result->>'disposition'='waiting_for_authorization'))) THEN NULL ELSE execution_result END,
             paused=false,data=CASE WHEN jsonb_typeof(data)='object' THEN data-ARRAY['pause_reasons','native_retry','authorization_requests','native_clarification','organization_clarification','clarification_deadline','clarification_interaction_id','clarification_questions'] ELSE data END,
             updated_by=$4,updated_at=clock_timestamp(),revision=revision+1
         WHERE id=$1 AND (status NOT IN ('SUCCESS','ERROR') OR lease_token IS NOT NULL
               OR lease_expires_at IS NOT NULL OR (lease_owner IS NOT NULL AND NOT $3)
               OR cancel_requested OR next_attempt_at IS NOT NULL OR paused
               OR (jsonb_typeof(data)='object' AND data ? 'pause_reasons'))
         RETURNING revision,clock_timestamp(),goal_id,parent_id IS NOT NULL",
    )
    .bind(work_id)
    .bind(reason)
    .bind(keep_native_owner || queued_link.is_some())
    .bind(scope.user)
    .fetch_optional(&mut **tx)
    .await?;
    if stopped.is_some() {
        cancel_external(tx, work_id).await?;
        // The public event includes the Goal outcome, which is reconciled
        // after commit. Interrupt in-flight owners without waiting for it.
        super::control::wake_owner(tx, work_id).await?;
    }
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
    Ok(stopped)
}

type Stop = (i32, chrono::DateTime<chrono::Utc>, Option<Uuid>, bool);

/// Stop authorization and cancellation commit together. The Harness dialog
/// may only terminate a root that is still paused for the observed agent.
pub(super) async fn stop_and_notify(
    pool: &PgPool,
    mut tx: Transaction<'_, Postgres>,
    scope: Scope,
    work_id: Uuid,
    paused_agent: Option<i32>,
    reason: &str,
) -> Result<(), LaunchError> {
    if let Some(agent_id) = paused_agent {
        let paused = sqlx::query_scalar::<_, Uuid>(
            "SELECT id FROM public.work WHERE id=$1 AND agent_id=$2 AND parent_id IS NULL
             AND paused AND deleted_at IS NULL AND status NOT IN ('SUCCESS','ERROR')
             FOR NO KEY UPDATE",
        )
        .bind(work_id)
        .bind(agent_id)
        .fetch_optional(&mut *tx)
        .await?;
        if paused.is_none() {
            tx.rollback().await?;
            return Ok(());
        }
    }
    let stopped = force_terminate(&mut tx, scope, work_id, reason).await?;
    let changed = stopped.is_some();
    let (revision, stopped_at, linked_goal, child) = match stopped {
        Some(stop) => stop,
        None => sqlx::query_as::<_, Stop>(
            "SELECT revision,clock_timestamp(),goal_id,parent_id IS NOT NULL
             FROM public.work WHERE id=$1",
        )
        .bind(work_id)
        .fetch_one(&mut *tx)
        .await?,
    };
    tx.commit().await?;
    // Goal takes Goal -> cycle -> Work locks, so the stop transaction must be
    // completed first. A repeated stop may repair a previously failed follow-up.
    let goal_id = match crate::app::goal::close_cycle_after_forced_work(pool, work_id, revision, stopped_at).await {
        Ok(goal_id) => goal_id,
        Err(error) => {
            let sqlstate = error.as_database_error().and_then(|cause| cause.code());
            tracing::warn!(%work_id, sqlstate = sqlstate.as_deref().unwrap_or("unavailable"),
                "Work force termination committed, Goal cycle follow-up failed");
            None
        }
    };
    if child && let Err(error) = super::collaboration::apply_terminal(pool, work_id, revision).await {
        tracing::warn!(%work_id, sqlstate=?error.as_database_error().and_then(|e|e.code()), "Work stop committed, collaboration follow-up failed");
    }
    if changed || goal_id.is_some() {
        let notification = async {
            let mut connection = pool.acquire().await?;
            crate::core::websocket::notify(
                &mut connection,
                "task.update",
                None,
                serde_json::json!({"id":work_id,"goal_id":goal_id.or(linked_goal)}),
            )
            .await
        }
        .await;
        if notification.is_err() {
            tracing::warn!(%work_id, "Work force termination committed, notification failed");
        }
    }
    Ok(())
}

async fn cancel_external(
    tx: &mut Transaction<'_, Postgres>,
    work_id: Uuid,
) -> Result<(), LaunchError> {
    if let Some(run) = sqlx::query_scalar::<_, Uuid>(
        "SELECT i.id FROM public.work w JOIN public.work_attempts p
           ON p.work_id=w.id AND p.attempt_number=w.attempt_count
         JOIN public.llm_inferences i ON i.id=CASE
             WHEN pg_input_is_valid(p.data#>>'{agent_run,request_run_id}','uuid')
             THEN (p.data#>>'{agent_run,request_run_id}')::uuid END
         WHERE w.id=$1 AND w.status='ERROR' AND p.worker_id=$2 AND p.data ? 'native_external'
           AND i.authority->>'source_kind'='work' AND i.authority->'source_id'=to_jsonb(w.id)
           AND i.authority#>>'{origin_claim,claim,driver}'='openai_messages'
           AND p.data#>'{native_external,attempt_id}'=i.request#>'{origin,attempt_id}'
           AND p.data#>'{native_external,lease_token}'=i.authority#>'{origin_claim,lease_token}'"
    ).bind(work_id).bind(WORKER).fetch_optional(&mut **tx).await? {
        crate::app::orchestration::execution::managed::cancel(tx, run)
            .await.map_err(super::execution::store_error)?;
    }
    Ok(())
}

async fn cancel_question(
    tx: &mut Transaction<'_, Postgres>,
    work: Uuid,
    message:&str,
) -> Result<(), sqlx::Error> {
    #[cfg(test)]
    crate::subscribe_response_events();
    if let Some((inference, question)) = crate::app::work::questions::cancel(tx,work,message).await? {
        crate::app::inference::store::stop_question(tx,work,inference,question).await
            .map_err(|_| sqlx::Error::Protocol("Failed to stop parked question".into()))?;
    }
    crate::app::messenger::questions::CANCEL.emit((&mut *tx,work)).await
        .map_err(|_|sqlx::Error::Protocol("Missing question cancellation responder".into()))??;
 if let Some(id)=sqlx::query_scalar::<_,String>("SELECT data#>>'{input_request,key}' FROM public.work WHERE id=$1
    AND (data->'native_process_activity'='true' OR (goal_id IS NOT NULL AND data ? 'native_goal_admission'))
    AND data#>>'{input_request,status}'='pending'")
 .bind(work).fetch_optional(&mut **tx).await?.and_then(|id|Uuid::parse_str(&id).ok()){
 crate::app::messenger::process_choices::close(tx,id).await?;
 if let Some(child)=sqlx::query_scalar::<_,Uuid>("UPDATE public.work c SET status='ERROR',paused=false,
     last_error=$3,feedback=$3,updated_at=clock_timestamp(),revision=c.revision+1,data=c.data-'pause_reasons'
     FROM public.work w WHERE w.id=$1 AND c.parent_id=w.id AND c.source_work_id=w.id
       AND c.goal_id=w.goal_id AND c.agent_id=w.agent_id AND c.status='DISPATCH' AND c.paused AND c.lease_token IS NULL
       AND c.data#>'{awaiting_reply,interaction_id}'=to_jsonb($2::uuid) AND w.data#>'{input_request,await_work_id}'=to_jsonb(c.id)
       RETURNING c.id").bind(work).bind(id).bind(message).fetch_optional(&mut **tx).await? {
     crate::core::websocket::notify(tx,"task.update",None,serde_json::json!({"id":child})).await?;
 }
 }

    sqlx::query("WITH closed AS (
        UPDATE public.messenger_interactions i SET status='CANCELLED',resolved_at=clock_timestamp()
        FROM public.work w WHERE w.id=$1 AND w.status='PLAN' AND w.paused
          AND i.kind='planner_clarification' AND i.status='PENDING'
          AND i.metadata->'work_id'=to_jsonb(w.id) AND w.data->'native_clarification'=to_jsonb(i.id)
        RETURNING w.attempt_count)
        UPDATE public.conversation_work_links l SET notification_state='SKIPPED',
             notification_work_attempt_count=closed.attempt_count
        FROM closed WHERE l.work_id=$1 AND l.notification_state='IDLE' AND l.notification_work_attempt_count=0
          AND l.notification_message_id IS NULL AND l.notification_lease_token IS NULL")
        .bind(work).execute(&mut **tx).await?;
    Ok(())
}
