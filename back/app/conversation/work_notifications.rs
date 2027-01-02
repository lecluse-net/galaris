//! Publish a native Chat work's terminal output through the Messenger journal.

use std::time::Duration;

use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sqlx::{Acquire, FromRow, PgPool, Postgres, Transaction};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    app::{
        agent::dialogue::lock_human_dialogue_for_role,
        inference::contracts::InferenceError,
        messenger::{
            native_input::lock_target,
            native_reply::{Reply, ReplySource, publish_reply, work_reply_remote_id},
        },
    },
    core::authorize,
};

type Tx<'a> = Transaction<'a, Postgres>;
type Cursor = (DateTime<Utc>, Uuid);

pub(crate) const ACTION_PREFIX: &str = "direct-submit:";
const POLL_INTERVAL: Duration = Duration::from_secs(1);
const PAGE_SIZE: i64 = 16;

#[derive(FromRow)]
struct Pending {
    id: Uuid,
    created_at: DateTime<Utc>,
    room_id: Uuid,
}

/// Recover pending delivery from the Work and Conversation journals after any
/// restart. The cursor only orders the next scan and never claims ownership.
pub(crate) async fn serve(pool: PgPool, shutdown: CancellationToken) {
    let mut tick = crate::app::signals::WORK_RESULT.clock(POLL_INTERVAL);
    let mut cursor = None;
    loop {
        tokio::select! {
            biased;
            _ = shutdown.cancelled() => return,
            _ = tick.tick() => {}
        }
        let pending = tokio::select! {
            biased;
            _ = shutdown.cancelled() => return,
            pending = pending_after(&pool, cursor) => pending,
        };
        let pending = match pending {
            Ok(pending) => pending,
            Err(error) => {
                tick.retry();
                let sqlstate = error.as_database_error().and_then(|error| error.code());
                tracing::warn!(
                    sqlstate = sqlstate.as_deref().unwrap_or("unknown"),
                    "Could not read the native Chat Work notification queue"
                );
                continue;
            }
        };
        if !pending.is_empty() || cursor.is_some() { tick.retry(); }
        // A denied link remains available when its authority returns. Page
        // past it so an inaccessible room never delays unrelated delivery.
        cursor = if pending.len() == PAGE_SIZE as usize {
            pending.last().map(|link| (link.created_at, link.id))
        } else {
            None
        };
        for link in pending {
            let result = tokio::select! {
                biased;
                _ = shutdown.cancelled() => return,
                result = publish_one(&pool, &link) => result,
            };
            match result {
                Ok(()) | Err(InferenceError::Forbidden) => {}
                Err(error) => {
                    tracing::warn!(link_id = %link.id, %error, "Chat Work notification awaits reconciliation");
                }
            }
        }
    }
}

async fn pending_after(pool: &PgPool, cursor: Option<Cursor>) -> Result<Vec<Pending>, sqlx::Error> {
    sqlx::query_as(
        "SELECT link.id,link.created_at,r.room_id FROM public.conversation_work_links link
         JOIN public.conversation_rounds r ON r.id=link.round_id AND r.room_id IS NOT NULL
         JOIN public.work work ON work.id=link.work_id
         JOIN public.work_attempts attempt ON attempt.work_id=work.id
              AND attempt.attempt_number=work.attempt_count
         WHERE link.notification_state='IDLE' AND link.notification_message_id IS NULL
           AND link.notification_lease_token IS NULL AND link.notification_lease_expires_at IS NULL
           AND coalesce(link.notification_work_attempt_count,0)=0
           AND work.lease_owner='rust-task-text' AND work.deleted_at IS NULL
           AND work.lease_token IS NULL AND work.lease_expires_at IS NULL
           AND work.next_attempt_at IS NULL AND NOT work.cancel_requested
           AND attempt.worker_id=work.lease_owner
           AND (attempt.phase='DISPATCH'
                OR (attempt.phase='CREATE' AND work.status='ERROR'
                    AND ((work.forced_route IS NULL AND (work.forced_effort IS NULL OR work.forced_effort='high'))
                         OR (work.forced_route='EXEC' AND work.forced_effort IS NULL))
                    AND attempt.data#>>'{agent_run,work_step}'='dispatch')
                OR (attempt.phase='PLAN' AND ((work.forced_route IS NULL AND (work.forced_effort IS NULL OR work.forced_effort='high'))
                         OR (work.forced_route='PLAN' AND (work.forced_effort IS NULL OR work.forced_effort='high')))
                    AND attempt.data#>>'{agent_run,work_step}' IN ('planning','synthesis')))
           AND attempt.finished_at IS NOT NULL AND attempt.retryable IS FALSE
           AND attempt.data->'native_chat_work_link'=to_jsonb(link.id)
           AND ((work.status='SUCCESS' AND attempt.status='SUCCESS')
                OR (work.status='ERROR' AND attempt.status IN ('ERROR','CANCELLED'))
                OR (work.status='ERROR' AND attempt.phase='CREATE' AND attempt.status='SUCCESS'
                    AND work.data->'native_dispatch_handoff_failure'=to_jsonb(attempt.id))
                OR (work.status='ERROR' AND attempt.phase='PLAN' AND attempt.status='SUCCESS'
                    AND (work.plan->'failure_work_id' IS NOT NULL
                         OR work.data->'native_planner_resume_failure'=to_jsonb(attempt.id))))
           AND ($1::timestamptz IS NULL OR (link.created_at,link.id)>($1,$2::uuid))
         ORDER BY link.created_at,link.id LIMIT $3",
    )
    .bind(cursor.map(|(at, _)| at))
    .bind(cursor.map(|(_, id)| id))
    .bind(PAGE_SIZE)
    .fetch_all(pool)
    .await
}

async fn publish_one(pool: &PgPool, link: &Pending) -> Result<(), InferenceError> {
    let mut db = pool.begin().await.map_err(storage)?;
    if crate::app::messenger::native_reply::try_notification_room(&mut db, link.room_id)
        .await.map_err(storage)?
    {
        publish_terminal_work_in(&mut db, link.id).await?;
    }
    db.commit().await.map_err(storage)
}

#[derive(FromRow)]
struct Source {
    round_id: Uuid,
    room_id: Uuid,
    requester: i32,
}

#[derive(FromRow)]
struct Terminal {
    work_id: Uuid,
    attempt_id: Uuid,
    bare: bool,
    external: bool,
    phase: String,
    success: bool,
    input_id: Uuid,
    language: String,
    label: String,
    attempt_count: i32,
    attempt_status: String,
    role_id: Value,
    result: Option<String>,
    result_ref: Option<Value>,
    feedback: Option<String>,
    notification_state: String,
    notification_message_id: Option<Uuid>,
    notification_work_attempt_count: Option<i32>,
}

/// Keep the accepted Messenger message and the owning link acknowledgment in
/// one source transaction. A refused write cannot leave a message behind.
pub(crate) async fn publish_terminal_work_in(
    db: &mut Tx<'_>,
    link_id: Uuid,
) -> Result<Option<Uuid>, InferenceError> {
    let mut savepoint = db.begin().await.map_err(storage)?;
    let outcome = publish_locked(&mut savepoint, link_id).await;
    if outcome.is_ok() {
        savepoint.commit().await.map_err(storage)?;
    } else {
        savepoint.rollback().await.map_err(storage)?;
    }
    outcome
}

async fn publish_locked(db: &mut Tx<'_>, link_id: Uuid) -> Result<Option<Uuid>, InferenceError> {
    let Some(source) = sqlx::query_as::<_, Source>(
        "SELECT r.id AS round_id,r.room_id,r.requester_user_id AS requester
         FROM public.conversation_work_links l JOIN public.conversation_rounds r ON r.id=l.round_id
         WHERE l.id=$1 AND (starts_with(l.action_key,$2) OR l.action_key ~ '^(submit|replace):') AND r.requester_user_id IS NOT NULL",
    )
    .bind(link_id)
    .bind(ACTION_PREFIX)
    .fetch_optional(&mut **db)
    .await
    .map_err(storage)?
    else {
        return Ok(None);
    };

    // Chat admissions take the room first. Work settlement has no room lock.
    let target = lock_target(db, source.room_id, source.requester)
        .await?
        .ok_or(InferenceError::Forbidden)?;
    let Some(terminal) = terminal(db, link_id, &source, target.agent_id).await? else {
        return Ok(None);
    };
    let role_id: Option<i32> =
        serde_json::from_value(terminal.role_id.clone()).map_err(|_| InferenceError::Forbidden)?;
    if !authorize::lock_any(db, source.requester, role_id, &["CHAT_SEND"])
        .await
        .map_err(storage)?
        || !lock_human_dialogue_for_role(db, target.agent_id, source.requester, role_id)
            .await
            .map_err(storage)?
    {
        return Err(InferenceError::Forbidden);
    }
    if terminal.notification_work_attempt_count == Some(terminal.attempt_count) {
        return match terminal.notification_state.as_str() {
            "DELIVERED" => {
                delivered_message(db, link_id, &source, target.agent_id, &terminal).await
            }
            "SKIPPED" => Ok(None),
            _ => Err(InferenceError::Forbidden),
        };
    }
    if terminal.notification_state != "IDLE"
        || terminal.notification_message_id.is_some()
        || terminal.notification_work_attempt_count.unwrap_or_default() != 0
    {
        return Err(InferenceError::Forbidden);
    }

    let already_delivered=terminal.success && crate::app::messenger::native_history::delivery::delivered(
        db,&target,terminal.work_id,terminal.attempt_id,terminal.result.as_deref().unwrap_or_default(),
    ).await?;
    let message = if terminal.attempt_status == "CANCELLED" || already_delivered {
        None
    } else {
        let text = notification_text(&terminal);
        Some(
            publish_reply(
                db,
                Reply {
                    room_id: source.room_id,
                    agent_id: target.agent_id,
                    anchor_id: terminal.input_id,
                    text: &text,
                    source: ReplySource::Work {
                        link_id,
                        round_id: source.round_id,
                        work_id: terminal.work_id,
                        attempt_count: terminal.attempt_count,
                    },
                },
            )
            .await?,
        )
    };
    acknowledge(db, link_id, &terminal, message).await?;
    Ok(message)
}

async fn delivered_message(
    db: &mut Tx<'_>,
    link: Uuid,
    source: &Source,
    agent_id: i32,
    terminal: &Terminal,
) -> Result<Option<Uuid>, InferenceError> {
    let Some(message) = terminal.notification_message_id else {
        return Ok(None);
    };
    // Moderation or a missing receipt must never generate a replacement. A
    // replay can return only the actual message for this exact delivery.
    sqlx::query_scalar(
        "SELECT reply.id FROM public.messenger_messages reply
         JOIN public.messenger_messages input ON input.id=$2
         JOIN public.messenger_users sender ON sender.id=reply.sender_messenger_user_id
              AND sender.service_id=input.service_id AND sender.agent_id=$4 AND sender.is_ai
              AND sender.external_id='agent:' || $4::integer::text AND sender.deleted_at IS NULL
         WHERE reply.id=$1 AND reply.messenger_room_id=$3 AND reply.messenger_room_id=input.messenger_room_id
           AND reply.connection_id=input.connection_id AND reply.service_id=input.service_id
           AND reply.messenger_user_id=input.sender_messenger_user_id AND reply.user_id=input.user_id
           AND reply.contact_memory_item_id IS NOT DISTINCT FROM input.contact_memory_item_id
           AND reply.room_id=input.room_id AND reply.topic_id IS NOT DISTINCT FROM input.topic_id
           AND reply.topic_overridden=input.topic_overridden AND reply.reply_to IS NULL
           AND reply.platform='internal' AND reply.direction='outbound' AND reply.status='accepted'
           AND reply.deleted_at IS NULL AND reply.remote_message_id=$5 AND reply.text=$6
           AND reply.metadata @> $7::jsonb
         FOR SHARE OF reply,sender",
    )
    .bind(message)
    .bind(terminal.input_id)
    .bind(source.room_id)
    .bind(agent_id)
    .bind(work_reply_remote_id(link, terminal.attempt_count))
    .bind(notification_text(terminal))
    .bind(json!({
        "conversation_round_id":source.round_id,
        "conversation_work_link_id":link,
        "work_id":terminal.work_id,
        "work_attempt_count":terminal.attempt_count,
        "sender_agent_id":agent_id,
    }))
    .fetch_optional(&mut **db)
    .await
    .map_err(storage)
}

async fn terminal(
    db: &mut Tx<'_>,
    link_id: Uuid,
    source: &Source,
    agent_id: i32,
) -> Result<Option<Terminal>, InferenceError> {
    let mut result: Option<Terminal> = sqlx::query_as(
        "SELECT t.id AS work_id,a.id AS attempt_id,a.phase,t.status='SUCCESS' AS success,
                (a.data->'native_exec_forced' IS DISTINCT FROM 'true'::jsonb
                  AND (a.phase<>'PLAN' OR t.forced_route IS DISTINCT FROM 'PLAN')) AS bare,
                (a.data ? 'native_external') AS external,
                m.id AS input_id,r.language,t.label,t.attempt_count,
                a.status AS attempt_status,a.data->'native_chat_work_role_id' AS role_id,
                t.execution_result->>'result' AS result,t.feedback,
                t.execution_result->'native_result' AS result_ref,
                l.notification_state,l.notification_message_id,l.notification_work_attempt_count
         FROM public.conversation_work_links l
         JOIN public.conversation_rounds r ON r.id=l.round_id
         JOIN public.messenger_rooms room ON room.id=r.room_id
         JOIN public.conversation_round_messages input ON input.round_id=r.id AND input.role='input'
              AND input.sequence=1 AND input.consumed_at IS NOT NULL
         JOIN public.messenger_messages m ON m.id=input.message_id AND m.messenger_room_id=room.id
              AND m.connection_id=room.connection_id AND m.room_id=room.external_id
              AND m.platform='internal' AND m.direction='inbound' AND m.status='admitted'
              AND m.created_by=$5 AND m.requester_user_id=$5 AND m.deleted_at IS NULL
         JOIN public.messenger_users human ON human.id=m.sender_messenger_user_id AND human.id=m.messenger_user_id
              AND human.service_id=m.service_id AND human.galaris_user_id=$5
              AND human.agent_id IS NULL AND NOT human.is_ai AND human.deleted_at IS NULL
              AND human.external_id=m.user_id AND human.external_id='user:' || $5::integer::text
         JOIN public.work t ON t.id=l.work_id
         JOIN public.work_attempts a ON a.work_id=t.id AND a.attempt_number=t.attempt_count
         WHERE l.id=$1
           AND r.id=$3 AND r.room_id=$4 AND r.requester_user_id=$5
           AND r.contact_memory_item_id IS NOT DISTINCT FROM m.contact_memory_item_id
           AND t.contact_memory_item_id IS NOT DISTINCT FROM m.contact_memory_item_id
           AND r.status='SUCCEEDED' AND r.finished_at IS NOT NULL AND r.voice_session_id IS NULL
           AND r.delivery_state='DELIVERED' AND r.lease_token IS NULL AND r.lease_expires_at IS NULL
           AND r.control_action IS NULL AND r.effect_started
           AND ((l.action_key ~ ('^' || $2::text || '[0-9a-f]{32}$')
                  AND r.execution_result#>'{metadata,deterministic_control}'='true'::jsonb)
             OR (l.action_key ~ '^(submit|replace):[0-9a-f]{32}$'
                 AND t.data->>'conversation_action_key'=l.action_key
                 AND t.data#>>'{native_chat_submission,source_digest}'=encode(sha256(convert_to(m.text,'UTF8')),'hex')
                 AND EXISTS(SELECT FROM public.conversation_round_attempts proof
                    WHERE proof.round_id=r.id AND proof.attempt_number=r.attempt_count AND proof.status='SUCCESS'
                    AND proof.inference_admission->'native_submissions'->(t.id::text)=t.data#>'{native_chat_submission,operation}')))
           AND NOT EXISTS (SELECT FROM public.conversation_round_messages other
                           WHERE other.round_id=r.id AND other.role='input' AND other.message_id<>m.id)
           AND EXISTS (
               SELECT FROM public.conversation_round_messages output
               JOIN public.messenger_messages ack ON ack.id=output.message_id
               JOIN public.messenger_users sender ON sender.id=ack.sender_messenger_user_id
                    AND sender.service_id=m.service_id AND sender.agent_id=$6
                    AND sender.is_ai AND sender.deleted_at IS NULL
               WHERE output.round_id=r.id AND output.role='output' AND output.sequence=1
                 AND output.response_sequence=1 AND ack.direction='outbound' AND ack.status='accepted'
                 AND ack.platform='internal' AND ack.deleted_at IS NULL
                 AND ack.contact_memory_item_id IS NOT DISTINCT FROM m.contact_memory_item_id
                 AND ack.messenger_room_id=room.id AND ack.connection_id=m.connection_id AND ack.service_id=m.service_id
                 AND ack.messenger_user_id=human.id AND ack.remote_message_id='standalone-round:' || r.id::text
                 AND ack.metadata->'conversation_round_id'=to_jsonb(r.id)
               FOR SHARE OF output,ack,sender)
           AND t.agent_id=$6 AND t.requester_user_id=$5 AND t.parent_id IS NULL
           AND t.messenger_message_id=m.id AND t.messenger_connection_id=m.connection_id
           AND t.message_platform='internal' AND t.message_group_id=room.id::text
           AND t.data->>'origin'='conversation' AND t.data->'conversation_round_id'=to_jsonb(r.id)
           AND t.data->'message_id'=to_jsonb(m.id)
           AND t.lease_owner='rust-task-text' AND t.lease_token IS NULL AND t.lease_expires_at IS NULL
           AND t.next_attempt_at IS NULL AND NOT t.paused AND NOT t.cancel_requested AND t.deleted_at IS NULL
           AND a.worker_id=t.lease_owner AND a.finished_at IS NOT NULL
           AND a.retryable IS FALSE AND a.data->'native_chat_work_link'=to_jsonb(l.id)
           AND ((a.phase='DISPATCH' AND a.data->'native_exec_forced'='true'::jsonb)
                OR (a.phase='PLAN' AND t.forced_route='PLAN'
                    AND (t.forced_effort IS NULL OR t.forced_effort='high')
                    AND t.data->>'conversation_action_key'=l.action_key)
                OR (NOT (a.data ? 'native_exec_forced')
                    AND ((t.forced_route IS NULL AND (t.forced_effort IS NULL OR t.forced_effort='high'))
                         OR (t.forced_route='EXEC' AND t.forced_effort IS NULL AND a.phase<>'PLAN'))
                    AND t.data->>'conversation_action_key'=l.action_key
                    AND (a.phase='PLAN' OR
                         (t.plan IS NULL AND (a.phase='DISPATCH' OR (a.phase='CREATE' AND t.status='ERROR'))))))
           AND a.data#>'{agent_run,work_id}'=to_jsonb(t.id)
           AND a.data#>'{agent_run,attempt_id}'=to_jsonb(a.id)
           AND a.data ? 'native_chat_work_role_id'
           AND NOT EXISTS (SELECT FROM public.work_attempts newer WHERE newer.work_id=t.id
                           AND newer.attempt_number>a.attempt_number)
           AND ((t.status='SUCCESS' AND a.status='SUCCESS'
                 AND t.execution_result @> '{\"success\":true,\"disposition\":\"completed\",
                      \"tools_used\":[],\"structured_output\":null}'::jsonb
                 AND t.execution_result->>'schema_version'=CASE WHEN a.phase='PLAN'
                     THEN 'galaris.execution-result/v1' ELSE 'galaris.execution-result/v2' END)
                OR (t.status='ERROR' AND a.status IN ('ERROR','CANCELLED'))
                OR (t.status='ERROR' AND a.phase='CREATE' AND a.status='SUCCESS'
                    AND t.data->'native_dispatch_handoff_failure'=to_jsonb(a.id))
                OR (t.status='ERROR' AND a.phase='PLAN' AND a.status='SUCCESS'
                    AND (t.plan->'failure_work_id' IS NOT NULL
                         OR t.data->'native_planner_resume_failure'=to_jsonb(a.id))))
           AND l.notification_lease_token IS NULL AND l.notification_lease_expires_at IS NULL
         FOR UPDATE OF l FOR SHARE OF r,input,m,human,t,a",
    )
    .bind(link_id)
    .bind(ACTION_PREFIX)
    .bind(source.round_id)
    .bind(source.room_id)
    .bind(source.requester)
    .bind(agent_id)
    .fetch_optional(&mut **db)
    .await
    .map_err(storage)?;
    if let Some(terminal) = &mut result {
        if terminal.external {
            if !has_external_dispatch_proof(db, terminal).await? {
                return Ok(None);
            }
        } else if terminal.bare && !has_bare_dispatch_proof(db, terminal).await? {
            return Ok(None);
        }
        if terminal.phase == "PLAN" && !has_plan_terminal_proof(db, terminal).await? {
            return Ok(None);
        }
        if let Some(reference) = &terminal.result_ref {
            terminal.result = Some(crate::app::conversation::execution_port::work::result_content::answer(
                db, terminal.work_id, reference,
            ).await.map_err(storage)?);
        }
    }
    Ok(result)
}

/// An external executor uses the deterministic decision in CREATE. Bind the
/// terminal result to the same assignment sealed before objective preparation.
async fn has_external_dispatch_proof(
    db: &mut Tx<'_>,
    terminal: &Terminal,
) -> Result<bool, InferenceError> {
    sqlx::query_scalar(
        r#"SELECT EXISTS (
            SELECT FROM public.work w
            JOIN public.work_attempts a ON a.work_id=w.id AND a.id=$2
            JOIN public.work_attempts d ON d.work_id=w.id AND d.attempt_number=1
            JOIN public.conversation_work_links l ON l.work_id=w.id
                AND a.data->'native_chat_work_link'=to_jsonb(l.id)
            JOIN public.conversation_round_attempts prepared ON prepared.round_id=l.round_id
                AND prepared.status='SUCCESS' AND prepared.worker_id=$3
            JOIN public.llm_inferences i ON i.id=prepared.id AND i.status='completed'
            WHERE w.id=$1 AND w.attempt_count=2 AND a.attempt_number=2 AND a.phase='DISPATCH'
                AND d.phase='CREATE' AND d.worker_id=a.worker_id AND d.status='SUCCESS'
                AND d.finished_at IS NOT NULL AND d.retryable IS FALSE
                AND d.data->'native_chat_work_link'=a.data->'native_chat_work_link'
                AND d.data->'native_chat_work_role_id'=a.data->'native_chat_work_role_id'
                AND d.data->>'driver_code'='openai_messages' AND d.data->'executor_attempt'=to_jsonb(a.id)
                AND w.dispatch_result @> '{"success":true,"driver_code":"openai_messages",
                    "decision":{"route":"EXEC","effort":"standard"},"decision_inference":null}'
                AND w.plan IS NULL AND (w.status='ERROR' OR a.data->'external_sent'='true')
                AND a.data#>>'{agent_run,driver_code}'='openai_messages'
                AND a.data#>'{native_external,context,chat_link}'=to_jsonb(l.id)
                AND a.data#>'{native_external,context,role}'=a.data->'native_chat_work_role_id'
                AND a.data#>'{native_external,context,requester}'=to_jsonb(w.requester_user_id)
                AND a.data#>'{native_external,context,agent}'=to_jsonb(w.agent_id)
                AND i.request->>'purpose'='conversation.work_objective'
                AND i.authority#>'{origin_claim,input_id}'=to_jsonb(w.messenger_message_id)
                AND i.authority#>'{origin_claim,role_id}'=a.data->'native_chat_work_role_id'
                AND i.authority#>'{origin_claim,external_target}'=a.data#>'{native_external,target}'
        )"#,
    )
    .bind(terminal.work_id)
    .bind(terminal.attempt_id)
    .bind(super::work_command::worker::WORKER)
    .fetch_one(&mut **db)
    .await
    .map_err(storage)
}

/// Match the dispatch journal receipt and the execution it authorized.
/// The caller already holds both the latest Work attempt and its link.
async fn has_bare_dispatch_proof(
    db: &mut Tx<'_>,
    terminal: &Terminal,
) -> Result<bool, InferenceError> {
    let contributed=terminal.phase=="DISPATCH" && terminal.attempt_count==3 &&
        crate::app::conversation::execution_port::work::native_text::delegation::synthesis(db,terminal.work_id,terminal.attempt_id,true)
        .await.map_err(storage)?;
    let retried = terminal.phase == "DISPATCH" && terminal.attempt_count > 2 && !contributed
        && crate::app::conversation::execution_port::work::inference::valid_chat_retry_in(db, terminal.work_id, terminal.attempt_id)
            .await.map_err(storage)?;
    sqlx::query_scalar(
        r#"SELECT EXISTS (
           SELECT FROM public.work t
           JOIN public.work_attempts a ON a.work_id=t.id AND a.id=$2
           JOIN public.work_attempts dispatch ON dispatch.work_id=t.id
              AND to_jsonb(dispatch.attempt_number)=COALESCE(t.data->'native_dispatch_number','1'::jsonb)
           CROSS JOIN LATERAL (
               SELECT dispatch.data#>'{native_text,inference_id}' AS inference_id,
                      dispatch.data#>'{agent_run,request_run_id}' AS run_id,
                      dispatch.data#>'{native_text,dispatch}' AS executor
           ) frozen
           CROSS JOIN LATERAL (
               SELECT dispatch.data->'agent_inference_receipts'->(frozen.inference_id#>>'{}') AS dispatch,
                      a.data->'agent_inference_receipts'->(a.data#>>'{native_text,inference_id}') AS execution
           ) receipts
           WHERE t.id=$1 AND a.attempt_number=t.attempt_count
             AND dispatch.phase='CREATE' AND dispatch.worker_id=a.worker_id
             AND dispatch.finished_at IS NOT NULL AND dispatch.retryable IS FALSE
             AND NOT (dispatch.data ? 'native_exec_forced')
             AND dispatch.data->'native_chat_work_link'=a.data->'native_chat_work_link'
             AND dispatch.data->'native_chat_work_role_id'=a.data->'native_chat_work_role_id'
             AND dispatch.data#>>'{agent_run,work_step}'='dispatch'
             AND dispatch.data#>>'{agent_run,driver_code}'='internal'
             AND dispatch.data#>'{agent_run,work_id}'=to_jsonb(t.id)
             AND dispatch.data#>'{agent_run,attempt_id}'=to_jsonb(dispatch.id)
             AND dispatch.data#>'{agent_run,dispatch_inference_id}'=frozen.inference_id
             AND dispatch.data#>'{native_text,claim,work_id}'=to_jsonb(t.id)
             AND dispatch.data#>'{native_text,claim,attempt_id}'=to_jsonb(dispatch.id)
             AND dispatch.data#>'{native_text,claim,run_id}'=frozen.run_id
             AND jsonb_typeof(frozen.inference_id)='string' AND jsonb_typeof(frozen.run_id)='string'
             AND jsonb_typeof(frozen.executor)='object'
             AND (
                 (a.phase='CREATE' AND a.id=dispatch.id AND
                  (a.status='CANCELLED'
                   OR (((a.status='ERROR' AND receipts.dispatch->>'status' IN ('completed','failed','interrupted','stopped'))
                        OR (a.status='SUCCESS' AND receipts.dispatch->>'status'='completed'
                            AND t.data->'native_dispatch_handoff_failure'=to_jsonb(dispatch.id)
                            AND t.dispatch_result#>'{decision_inference,inference_id}'=frozen.inference_id
                            AND t.dispatch_result#>'{decision_inference,run_id}'=frozen.run_id))
                       AND receipts.dispatch->'run_id'=frozen.run_id
                       AND t.execution_result @> '{"schema_version":"galaris.execution-result/v2","success":false,
                           "disposition":"completed","metadata":{"stage":"dispatch"}}'::jsonb
                       AND t.execution_result#>'{metadata,dispatch_inference_id}'=frozen.inference_id)))
                 OR
                 (a.phase='DISPATCH' AND ($4 OR a.attempt_number=dispatch.attempt_number+CASE WHEN $3 THEN 2 ELSE 1 END)
                  AND dispatch.status='SUCCESS'
                  AND receipts.dispatch->'run_id'=frozen.run_id AND receipts.dispatch->>'status'='completed'
                  AND t.dispatch_result @> '{"success":true,"driver_code":"internal",
                      "decision":{"route":"EXEC","clarification_questions":[]}}'::jsonb
                  AND t.dispatch_result#>>'{decision,organization}' IN ('direct','tracked')
                  AND t.dispatch_result#>'{decision_inference,inference_id}'=frozen.inference_id
                  AND t.dispatch_result#>'{decision_inference,run_id}'=frozen.run_id
                  AND t.dispatch_result#>'{decision,effort}'=to_jsonb(t.effort)
                  AND a.data#>'{agent_run,effort}'=to_jsonb(t.effort)
                  AND a.data#>'{agent_run,execution_inference_id}'=a.data#>'{native_text,inference_id}'
                  AND a.data#>'{agent_run,request_run_id}'=a.data#>'{native_text,claim,run_id}'
                  AND a.data#>'{agent_run,model_id}'=a.data#>'{native_text,claim,model_id}'
                  AND a.data#>'{agent_run,model_code}'=a.data#>'{native_text,claim,model_code}'
                  AND a.data#>'{agent_run,reasoning_effort}'=a.data#>'{native_text,claim,reasoning_effort}'
                  AND a.data#>'{agent_run,request_limit}'=a.data#>'{native_text,claim,request_limit}'
                  AND a.data#>'{agent_run,executor_profile_effort}'=a.data#>'{native_text,claim,executor_profile_effort}'
                  AND a.data#>'{agent_run,driver_code}'=a.data#>'{native_text,claim,driver}'
                  AND (a.data#>>'{native_text,claim,driver}'='internal'
                       -- A delegated synthesis also runs on Claude Agent. In
                       -- addition to the child proof, verify its own inference.
                       OR (a.data#>>'{native_text,claim,driver}'='claude_embedded'
                          AND EXISTS (SELECT FROM public.llm_inferences i
                            WHERE i.id=CASE WHEN pg_input_is_valid(a.data#>>'{native_text,inference_id}','uuid')
                                        THEN (a.data#>>'{native_text,inference_id}')::uuid END
                              AND to_jsonb(i.id)=a.data#>'{native_text,inference_id}'
                              AND i.authority->'manual_driver'='true'::jsonb
                              AND i.authority->>'source_kind'='work'
                              AND i.authority->'source_id'=to_jsonb(t.id)
                              AND i.authority#>'{origin_claim,claim}'=a.data#>'{native_text,claim}'
                              AND i.authority#>'{origin_claim,lease_token}'=to_jsonb(a.lease_token)
                              AND i.request->'run_id'=a.data#>'{agent_run,request_run_id}'
                              AND i.request->>'purpose'='agent.exec'
                              AND (a.status='CANCELLED' OR i.status=receipts.execution->>'status')
                            FOR SHARE OF i)))
                  AND a.data#>'{native_text,claim,work_id}'=to_jsonb(t.id)
                  AND a.data#>'{native_text,claim,attempt_id}'=to_jsonb(a.id)
                  AND a.data#>'{native_text,claim,agent_id}'=to_jsonb(t.agent_id)
                  AND ($3 OR $4 OR (t.effort='standard' AND a.data#>>'{agent_run,executor_profile_effort}'='standard'
                        AND (a.data#>'{native_text,claim}'=frozen.executor->'executor_claim'
                          -- Older dispatchers bound the driver at handoff.
                          OR (a.data#>>'{native_text,claim,driver}'='claude_embedded'
                            AND frozen.executor#>>'{executor_claim,driver}'='internal'
                            AND a.data#>'{native_text,claim}'=jsonb_set(frozen.executor->'executor_claim',
                                '{driver}',to_jsonb('claude_embedded'::text))))
                        AND a.data#>'{native_text,inference_id}'=frozen.executor->'executor_id')
                       OR (t.effort='high' AND a.data#>>'{agent_run,executor_profile_effort}' IN ('high','standard')))
                  AND (a.status='CANCELLED'
                       OR (receipts.execution->'run_id'=a.data#>'{agent_run,request_run_id}'
                           AND ((a.status='SUCCESS' AND receipts.execution->>'status'='completed')
                                OR (a.status='ERROR'
                                    AND receipts.execution->>'status' IN ('failed','interrupted','stopped'))))))
                 OR
                 (a.phase='PLAN' AND a.attempt_number-dispatch.attempt_number-CASE WHEN t.data ? 'native_planner_resume' THEN 1 ELSE 0 END IN (1,2) AND dispatch.status='SUCCESS'
                  AND receipts.dispatch->'run_id'=frozen.run_id AND receipts.dispatch->>'status'='completed'
                  AND t.dispatch_result @> '{"success":true,"driver_code":"internal",
                      "decision":{"route":"PLAN","effort":"high","clarification_questions":[]}}'::jsonb
                  AND t.dispatch_result#>>'{decision,organization}' IN ('direct','tracked')
                  AND t.dispatch_result#>'{decision_inference,inference_id}'=frozen.inference_id
                  AND t.dispatch_result#>'{decision_inference,run_id}'=frozen.run_id)
             )
           FOR SHARE OF dispatch
         )"#,
    )
    .bind(terminal.work_id)
    .bind(terminal.attempt_id)
    .bind(contributed)
    .bind(retried)
    .fetch_one(&mut **db)
    .await
    .map_err(storage)
}

/// A PLAN link names the root only. Match its archived publication and the
/// terminal decision before delivering the root's canonical text.
async fn has_plan_terminal_proof(
    db: &mut Tx<'_>,
    terminal: &Terminal,
) -> Result<bool, InferenceError> {
    sqlx::query_scalar(
        r#"SELECT EXISTS (
           SELECT FROM public.work t
           JOIN public.work_attempts a ON a.work_id=t.id AND a.id=$2
           JOIN public.work_attempts planner ON planner.work_id=t.id
              AND to_jsonb(planner.attempt_number-CASE WHEN t.data ? 'native_planner_resume' THEN 2 ELSE 1 END)=COALESCE(t.data->'native_dispatch_number','1'::jsonb)
           LEFT JOIN public.work_attempts recovery ON recovery.work_id=t.id
              AND recovery.attempt_number=planner.attempt_number+1
              AND recovery.worker_id=planner.worker_id AND recovery.phase='PLAN'
              AND recovery.status IN ('SUCCESS','ERROR') AND recovery.finished_at IS NOT NULL
              AND recovery.retryable IS FALSE AND recovery.data#>>'{agent_run,work_step}'='planning_recovery'
              AND recovery.data->'native_chat_work_link'=planner.data->'native_chat_work_link'
              AND recovery.data->'native_chat_work_role_id'=planner.data->'native_chat_work_role_id'
              AND recovery.data#>'{agent_run,execution_scope}'=t.data->'execution_scope'
              AND planner.data->'native_plan_recovery'=t.data->'blocked_recovery'
              AND planner.data#>'{native_plan_recovery,attempt_id}'=to_jsonb(recovery.id)
              AND planner.data#>'{native_plan_recovery,inference_id}'=recovery.data#>'{agent_run,recovery_inference_id}'
              AND recovery.data#>'{native_plan_recovery,publication}'=to_jsonb(planner.id)
           CROSS JOIN LATERAL (
               SELECT planner.data->'agent_run' AS planning,
                      COALESCE(recovery.id,planner.id) AS last_planner,
                      COALESCE(recovery.attempt_number,planner.attempt_number) AS planning_number,
                      a.data->'agent_run' AS active,
                      planner.data->'native_plan_publication' AS publication,
                      planner.data->'native_plan_synthesis' AS stage,
                      CASE WHEN a.id=recovery.id THEN planner.data->'native_plan_synthesis_result'
                           ELSE a.data->'native_plan_synthesis_result' END AS completion
           ) proof
           CROSS JOIN LATERAL (
               SELECT planner.data->'agent_inference_receipts'->(proof.planning->>'planning_inference_id') AS planning,
                      a.data->'agent_inference_receipts'->(proof.active->>'synthesis_inference_id') AS synthesis
           ) receipts
           WHERE t.id=$1 AND t.effort='high'
             AND (t.forced_route IS NULL OR (t.forced_route='PLAN'
                AND t.dispatch_result @> '{"success":true,"cost":0,"decision_inference":null,
                    "decision":{"route":"PLAN","effort":"high","organization":"direct"}}'::jsonb
                AND planner.data->'native_plan_forced'='true'::jsonb
                AND EXISTS (SELECT FROM public.work_attempts dispatch
                    WHERE dispatch.work_id=t.id AND dispatch.attempt_number=1 AND dispatch.worker_id=a.worker_id
                      AND dispatch.phase='CREATE' AND dispatch.status='SUCCESS' AND dispatch.cost=0
                      AND dispatch.finished_at IS NOT NULL AND NOT dispatch.retryable
                      AND dispatch.data->'native_plan_forced'='true'::jsonb
                      AND dispatch.data->'native_chat_work_link'=a.data->'native_chat_work_link'
                      AND dispatch.data->'native_chat_work_role_id'=a.data->'native_chat_work_role_id')))
             AND t.data#>'{execution_scope,grants}'='[]'::jsonb
             AND planner.worker_id=a.worker_id AND planner.phase='PLAN'
             AND planner.finished_at IS NOT NULL AND planner.retryable IS FALSE
             AND planner.data->'native_plan_workflow'='true'::jsonb
             AND planner.data->'native_chat_work_link'=a.data->'native_chat_work_link'
             AND planner.data->'native_chat_work_role_id'=a.data->'native_chat_work_role_id'
             AND proof.planning->>'work_step'='planning' AND proof.planning->>'driver_code'='internal'
             AND proof.planning->'work_id'=to_jsonb(t.id)
             AND proof.planning->'attempt_id'=to_jsonb(planner.id)
             AND proof.planning->'execution_scope'=t.data->'execution_scope'
             AND jsonb_typeof(proof.planning->'planning_inference_id')='string'
             AND jsonb_typeof(proof.planning->'request_run_id')='string'
             AND (NOT (planner.data ? 'native_plan_recovery') OR recovery.id IS NOT NULL)
             AND (a.id=proof.last_planner OR (
                   a.attempt_number=proof.planning_number+1 AND proof.active->>'work_step'='synthesis'
                   AND proof.active->>'driver_code'='internal'
                   AND proof.active->'execution_scope'=t.data->'execution_scope'
                   AND proof.stage=a.data->'native_plan_synthesis'
                   AND proof.stage->'attempt_id'=to_jsonb(a.id)
                   AND proof.stage->'lease_token'=to_jsonb(a.lease_token)
                   AND proof.stage->'inference_id'=proof.active->'synthesis_inference_id'
                   AND proof.stage->'run_id'=proof.active->'request_run_id'))
             AND (
                 (t.status='ERROR' AND a.status='CANCELLED')
                 OR (
                     t.execution_result @> '{"schema_version":"galaris.execution-result/v1",
                         "disposition":"completed","tools_used":[],"structured_output":null}'::jsonb
                     AND t.execution_result->'success'=to_jsonb(t.status='SUCCESS')
                     AND receipts.planning->'run_id'=proof.planning->'request_run_id'
                     AND (
                         (t.status='ERROR' AND a.id=planner.id AND a.status='ERROR' AND t.plan IS NULL
                          AND receipts.planning->>'status' IN ('completed','failed','interrupted','stopped'))
                         OR (t.status='ERROR' AND a.id=planner.id AND a.status='SUCCESS' AND t.plan IS NULL
                             AND receipts.planning->>'status'='completed'
                             AND t.data->'native_planner_resume_failure'=to_jsonb(a.id)
                             AND t.execution_result#>>'{metadata,stage}'='planner_resume'
                             AND t.execution_result#>'{metadata,interaction_id}'=a.data->'native_planner_question'
                             AND EXISTS (SELECT FROM public.messenger_interactions i
                                 WHERE to_jsonb(i.id)=a.data->'native_planner_question'
                                   AND i.kind='planner_clarification' AND i.status='EXPIRED'
                                   AND i.resolved_at IS NOT NULL AND i.expires_at<=clock_timestamp()
                                   AND i.metadata->'native_dispatch_attempt'=to_jsonb(a.id)
                                   AND i.metadata->'work_id'=to_jsonb(t.id)))
                         OR (
                             planner.status='SUCCESS' AND receipts.planning->>'status'='completed'
                             AND proof.publication->>'schema_version'='galaris.native-task-plan-publication/v1'
                             AND proof.publication->'evidence'=jsonb_build_object(
                                 'work_id',t.id,'attempt_id',planner.id,'lease_token',planner.lease_token,
                                 'run_id',proof.planning->'request_run_id',
                                 'inference_id',proof.planning->'planning_inference_id')
                             AND jsonb_typeof(proof.publication->'children')='array'
                             AND proof.publication->'children'<>'[]'::jsonb
                             AND t.execution_result#>'{metadata,child_work_ids}'=proof.publication->'children'
                             AND (
                                 (t.status='ERROR' AND a.id=proof.last_planner
                                  AND t.plan->'accounted_child_cost'=t.execution_result->'cost'
                                  AND EXISTS (
                                      SELECT FROM jsonb_array_elements(CASE
                                          WHEN jsonb_typeof(proof.publication->'children')='array'
                                          THEN proof.publication->'children' ELSE '[]'::jsonb END)
                                          WITH ORDINALITY AS child(id,position)
                                      WHERE child.id=t.plan->'failure_work_id'
                                        AND (to_jsonb(child.position-1)=t.plan->'cursor'
                                             OR (planner.data#>'{native_plan_progress,closing,0,work_id}'=child.id
                                                AND t.plan#>ARRAY['steps',t.plan->>'cursor','run_after_failure']='true'::jsonb))))
                                 OR (
                                     t.status='SUCCESS' AND a.status='SUCCESS'
                                     AND proof.stage->'publication'=proof.publication->'evidence'
                                     AND proof.stage->'published_revision'=proof.publication->'parent_revision'
                                     AND proof.stage->'execution_scope'=t.data->'execution_scope'
                                     AND jsonb_typeof(t.plan->'accounted_child_cost')='number'
                                     AND (
                                         (a.id=proof.last_planner
                                          AND proof.stage->'parent_revision'=to_jsonb(t.revision-1)
                                          AND proof.completion->>'kind'='preflight_fallback'
                                          AND proof.completion->'reservation'=proof.stage->'run_id'
                                          AND proof.completion->'child_cost'=t.plan->'accounted_child_cost'
                                          AND t.execution_result->'cost'=t.plan->'accounted_child_cost'
                                          AND t.execution_result->'result'=proof.stage->'aggregate')
                                         OR
                                         (a.attempt_number=proof.planning_number+1
                                          AND proof.stage->'parent_revision'=to_jsonb(t.revision-2)
                                          AND proof.completion->'inference_id'=proof.stage->'inference_id'
                                          AND proof.completion->'run_id'=proof.stage->'run_id'
                                          AND receipts.synthesis->'run_id'=proof.completion->'run_id'
                                          AND receipts.synthesis->'status'=proof.completion->'status'
                                          AND (proof.completion->>'status'='completed'
                                               OR (proof.completion->>'status'='failed'
                                                   AND t.execution_result->'result'=proof.stage->'aggregate')))
                                     )
                                 )
                             )
                         )
                     )
                 )
             )
           FOR SHARE OF planner
         )"#,
    )
    .bind(terminal.work_id)
    .bind(terminal.attempt_id)
    .fetch_one(&mut **db)
    .await
    .map_err(storage)
}

fn notification_text(terminal: &Terminal) -> String {
    if terminal.success {
        if let Some(result) = [terminal.result.as_deref(), terminal.feedback.as_deref()]
            .into_iter()
            .flatten()
            .map(str::trim)
            .find(|text| !text.is_empty())
        {
            return result.into();
        }
        return if terminal.language == "fr" {
            "✅ Le travail est terminé, sans résultat textuel."
        } else {
            "✅ The Work completed without a textual result."
        }
        .into();
    }
    // Detailed provider errors stay in the secured Work trace.
    let label = &terminal.label;
    if terminal.language == "fr" {
        format!(
            "⚠️ Un problème s’est produit pendant le travail « {label} » et je n’ai pas pu le terminer.\n\nCause : aucun détail technique n’a été fourni",
        )
    } else {
        format!(
            "⚠️ A problem occurred while running the work “{label}”, and I could not complete it.\n\nCause: no technical detail was provided",
        )
    }
}

async fn acknowledge(
    db: &mut Tx<'_>,
    link: Uuid,
    terminal: &Terminal,
    message: Option<Uuid>,
) -> Result<(), InferenceError> {
    let state = if message.is_some() {
        "DELIVERED"
    } else {
        "SKIPPED"
    };
    let written = sqlx::query(
        "UPDATE public.conversation_work_links SET notification_state=$4,
             notification_message_id=$5,notification_work_attempt_count=$3,
             notification_attempt_count=notification_attempt_count+1,notification_error=NULL
         WHERE id=$1 AND work_id=$2 AND notification_state='IDLE'
           AND coalesce(notification_work_attempt_count,0)=0
           AND notification_message_id IS NULL AND notification_lease_token IS NULL",
    )
    .bind(link)
    .bind(terminal.work_id)
    .bind(terminal.attempt_count)
    .bind(state)
    .bind(message)
    .execute(&mut **db)
    .await
    .map_err(storage)?;
    if written.rows_affected() != 1 {
        return Err(InferenceError::Forbidden);
    }
    Ok(())
}

fn storage(_error: impl std::fmt::Display) -> InferenceError {
    InferenceError::Storage
}
