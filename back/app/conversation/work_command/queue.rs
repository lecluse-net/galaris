//! Recover accepted Chat WorkItems that were left unclaimed at capacity.

use chrono::{DateTime, Utc};
use sqlx::{FromRow, PgPool};
use uuid::Uuid;

use crate::{
    app::{
        agent::dialogue::lock_human_dialogue_for_role,
        inference::contracts::InferenceError,
        inference::store::InferenceStore,
        messenger::{
            native_input::lock_work_target,
            native_reply::{Reply, ReplySource, publish_reply},
        },
        conversation::execution_port::work::chat_admission::{
            AcceptedChatWork, PreparedChatWork, QueueFailure, QueueKey, QueuedClaim,
            available_slots, claim_queued_in, close_queued_in,
        },
    },
    core::{authorize, crypto::Encryption},
};

use super::{
    Tx, admission_error,
    preparation::{
        PREPARATION_WORKER, Prepared, SourceScope, accepted_anchor_in, verified_accepted_in,
    },
    storage,
};

pub(crate) type Cursor = (DateTime<Utc>, Uuid);
const PAGE_SIZE: i64 = 16;

#[derive(FromRow)]
struct Candidate {
    id: Uuid,
    created_at: DateTime<Utc>,
}

#[derive(FromRow)]
struct AcceptedScope {
    topic_id: Option<Uuid>,
    tool: bool,
    room_id: Uuid,
    round_id: Uuid,
    link_id: Uuid,
    inference_id: Uuid,
    agent_id: i32,
    requester: i32,
}

/// Walk a bounded page in creation order. The cursor is only a scan position,
/// so a full agent or denied item never prevents another agent from starting.
pub(crate) async fn drain(
    pool: &PgPool,
    store: &InferenceStore,
    encryption: Option<&Encryption>,
    cursor: Option<Cursor>,
) -> Result<(Option<Cursor>, bool), InferenceError> {
    let candidates = sqlx::query_as::<_, Candidate>(
        "SELECT t.id,t.created_at FROM public.work t
         JOIN public.conversation_work_links link ON link.work_id=t.id
         WHERE t.lease_owner='rust-task-text' AND t.status='CREATE' AND t.attempt_count=0
           AND t.lease_token IS NULL AND t.lease_expires_at IS NULL AND t.next_attempt_at IS NULL
           AND NOT t.paused AND NOT t.cancel_requested AND t.deleted_at IS NULL
           AND ($1::timestamptz IS NULL OR (t.created_at,t.id)>($1,$2::uuid))
         ORDER BY t.created_at,t.id LIMIT $3",
    )
    .bind(cursor.map(|(at, _)| at))
    .bind(cursor.map(|(_, id)| id))
    .bind(PAGE_SIZE)
    .fetch_all(pool)
    .await
    .map_err(storage)?;
    if candidates.is_empty() {
        return Ok((None, cursor.is_some()));
    }
    let mut slots = available_slots(pool).await.map_err(admission_error)?;
    let full_page = candidates.len() == PAGE_SIZE as usize;
    let mut next = cursor;
    for candidate in candidates {
        if slots == 0 {
            return Ok((next, true));
        }
        let work_id = candidate.id;
        next = Some((candidate.created_at, work_id));
        match claim_one(pool, store, work_id, encryption).await {
            Ok(true) => slots -= 1,
            Ok(false) | Err(InferenceError::Forbidden) => {}
            Err(error) => tracing::warn!(%work_id, %error, "Queued Chat Work awaits claim"),
        }
    }
    Ok((if full_page { next } else { None }, true))
}

async fn claim_one(
    pool: &PgPool,
    store: &InferenceStore,
    work_id: Uuid,
    encryption: Option<&Encryption>,
) -> Result<bool, InferenceError> {
    let mut db = pool.begin().await.map_err(storage)?;
    let Some(scope) = lock_room_in(&mut db, work_id).await? else {
        return Ok(false);
    };
    let key = QueueKey {
        work_id,
        link_id: scope.link_id,
        round_id: scope.round_id,
    };
    if scope.tool {
        let decision = super::submit::claim(
            &mut db,
            store,
            key,
            scope.agent_id,
            scope.requester,
            scope.room_id,
            encryption,
        )
        .await;
        let started = matches!(decision, Ok(QueuedClaim::Started));
        match decision {
            Ok(QueuedClaim::Failed(_)) => acknowledge_failure_in(&mut db, key, None).await?,
            Ok(_) => {}
            Err(error @ InferenceError::Storage) => return Err(error),
            Err(_) => {
                if close_queued_in(&mut db, key, QueueFailure::SourceChanged)
                    .await
                    .map_err(admission_error)?
                {
                    acknowledge_failure_in(&mut db, key, None).await?;
                }
            }
        }
        db.commit().await.map_err(storage)?;
        return Ok(started);
    }
    let source_scope = SourceScope {
        room_id: scope.room_id,
        agent_id: scope.agent_id,
        requester: scope.requester,
        topic_id: scope.topic_id,
    };
    let prepared =
        match verified_accepted_in(&mut db, store, scope.inference_id, source_scope).await {
            Ok(prepared) => Some(prepared),
            Err(
                InferenceError::Forbidden
                | InferenceError::InvalidRequest(_)
                | InferenceError::InvalidOutput(_),
            ) => None,
            Err(error) => return Err(error),
        };
    let prepared = match prepared {
        Some(prepared)
            if prepared.round_id == scope.round_id
                && has_acknowledgement_in(
                    &mut db,
                    work_id,
                    &scope,
                    prepared.input_id,
                    &prepared.action_key,
                    false,
                )
                .await? =>
        {
            prepared
        }
        _ => {
            let anchor =
                accepted_anchor_in(&mut db, store, scope.inference_id, source_scope).await?;
            if !has_acknowledgement_in(
                &mut db,
                work_id,
                &scope,
                anchor.input_id,
                &anchor.action_key,
                true,
            )
            .await?
            {
                return Err(InferenceError::Forbidden);
            }
            if close_queued_in(&mut db, key, QueueFailure::SourceChanged)
                .await
                .map_err(admission_error)?
            {
                acknowledge_failure_in(&mut db, key, None).await?;
            }
            db.commit().await.map_err(storage)?;
            return Ok(false);
        }
    };
    let claim = claim_queued_in(
        &mut db,
        store,
        AcceptedChatWork {
            work_id,
            room_id: scope.room_id,
            agent_id: scope.agent_id,
            requester: scope.requester,
            draft: PreparedChatWork {
                submission: None,
                external_target: prepared.external_target.as_ref(),
                input_id: prepared.input_id,
                round_id: prepared.round_id,
                link_id: scope.link_id,
                action_key: &prepared.action_key,
                role_id: prepared.role_id,
                language: &prepared.language,
                source_text: &prepared.source_text,
                label: &prepared.label,
                context_html: &prepared.objective,
                effort: prepared.effort,
                reasoning_effort_override: prepared.reasoning_effort_override.as_deref(),
                preparation_cost: prepared.cost,
            },
        },
        encryption,
    )
    .await
    .map_err(admission_error)?;
    if let QueuedClaim::Failed(reason) = claim {
        let message = match reason {
            QueueFailure::SourceChanged => None,
            QueueFailure::ModelUnavailable | QueueFailure::MissingModel(_) => {
                failure_reply_in(&mut db, key, &scope, &prepared, reason).await?
            }
        };
        acknowledge_failure_in(&mut db, key, message).await?;
    }
    db.commit().await.map_err(storage)?;
    Ok(matches!(claim, QueuedClaim::Started))
}

/// Resolve the recorded audience before locking the Work. Current room grants
/// govern new Chat effects, not work already delegated by its accepted result.
async fn lock_room_in(
    db: &mut Tx<'_>,
    work_id: Uuid,
) -> Result<Option<AcceptedScope>, InferenceError> {
    sqlx::query_as(
        concat!("SELECT ", crate::app::dream::live::topic_at_admission!("r.topic_id", "t.messenger_message_id", "r.id"),
        " AS topic_id,room.id AS room_id,r.id AS round_id,l.id AS link_id,a.id AS inference_id,
                a.worker_id=$3 AS tool,
                t.agent_id,t.requester_user_id AS requester
         FROM public.work t JOIN public.conversation_work_links l ON l.work_id=t.id
         JOIN public.conversation_rounds r ON r.id=l.round_id AND r.requester_user_id=t.requester_user_id
         JOIN public.conversation_round_attempts a ON a.round_id=r.id AND a.attempt_number=r.attempt_count
         JOIN public.messenger_rooms room ON room.id=r.room_id AND room.connection_id=t.messenger_connection_id
         JOIN public.connections c ON c.id=room.connection_id AND c.agent_id=t.agent_id
         JOIN public.services s ON s.id=c.service_id AND s.code='chat'
         WHERE t.id=$1 AND t.lease_owner='rust-task-text' AND t.status='CREATE' AND t.attempt_count=0
           AND t.lease_token IS NULL AND t.lease_expires_at IS NULL AND t.next_attempt_at IS NULL
           AND NOT t.paused AND NOT t.cancel_requested AND t.deleted_at IS NULL
           AND ((r.status='SUCCEEDED' AND r.delivery_state='DELIVERED' AND r.effect_started
                 AND a.status='SUCCESS' AND a.worker_id=$2)
                OR (a.worker_id=$3 AND l.action_key ~ '^(submit|replace):[0-9a-f]{32}$'
                    AND r.finished_at IS NOT NULL AND t.data ? 'native_chat_submission'))
           AND room.kind='direct' AND room.conversation_type='text'
         FOR NO KEY UPDATE OF room SKIP LOCKED"),
    )
    .bind(work_id)
    .bind(PREPARATION_WORKER)
    .bind(crate::app::conversation::execution::NATIVE_TEXT_WORKER)
    .fetch_optional(&mut **db)
    .await
    .map_err(storage)
}

async fn has_acknowledgement_in(
    db: &mut Tx<'_>,
    work_id: Uuid,
    scope: &AcceptedScope,
    input_id: Uuid,
    action_key: &str,
    historical: bool,
) -> Result<bool, InferenceError> {
    Ok(sqlx::query_scalar::<_, bool>(
        "SELECT true FROM public.conversation_work_links l
           JOIN public.work work ON work.id=l.work_id AND work.messenger_message_id=$5
           JOIN public.conversation_rounds r ON r.id=l.round_id
           JOIN public.messenger_rooms room ON room.id=r.room_id
           JOIN public.conversation_round_messages i ON i.round_id=r.id AND i.role='input' AND i.sequence=1
           JOIN public.messenger_messages input ON input.id=i.message_id AND input.messenger_room_id=r.room_id
           JOIN public.conversation_round_messages output ON output.round_id=r.id AND output.role='output'
                     AND output.sequence=1 AND output.response_sequence=1
           JOIN public.messenger_messages ack ON ack.id=output.message_id AND ack.messenger_room_id=r.room_id
           JOIN public.messenger_users sender ON sender.id=ack.sender_messenger_user_id
           WHERE l.id=$1 AND l.work_id=$2 AND l.round_id=$3 AND l.action_key=$4 AND input.id=$5
             AND work.messenger_connection_id=input.connection_id
             AND work.data->>'origin'='conversation' AND work.data->'conversation_round_id'=to_jsonb(r.id)
             AND work.data->>'conversation_action_key'=l.action_key AND work.data->'message_id'=to_jsonb(input.id)
             AND r.execution_result#>'{metadata,deterministic_control}'='true'::jsonb
             AND r.execution_result->'success'='true'::jsonb
             AND r.execution_result->'tools_used'='[\"work_run\"]'::jsonb
             AND r.execution_result#>>'{messages,0,tool_name}'='work_run'
             AND r.execution_result#>>'{messages,0,content}'='Work admission completed: created=True, work=galaris://work/'||work.id::text
             AND r.execution_result#>'{messages,0,success}'='true'::jsonb
             AND ack.platform='internal' AND ack.direction='outbound'
             AND (ack.status IN ('accepted','sent') OR ($7 AND ack.deleted_at IS NOT NULL))
             AND ack.remote_message_id='standalone-round:'||r.id::text
             AND ($7 OR (room.deleted_at IS NULL AND ack.deleted_at IS NULL AND sender.deleted_at IS NULL
                         AND ack.text=r.execution_result->>'result'))
             AND ack.metadata->'conversation_round_id'=to_jsonb(r.id)
             AND ack.connection_id=input.connection_id AND ack.service_id=input.service_id
             AND ack.messenger_user_id=input.sender_messenger_user_id AND ack.user_id=input.user_id
             AND sender.agent_id=$6 AND sender.is_ai AND sender.service_id=ack.service_id
             AND sender.external_id='agent:'||$6::integer::text
           FOR SHARE OF output,ack,sender",
    )
    .bind(scope.link_id)
    .bind(work_id)
    .bind(scope.round_id)
    .bind(action_key)
    .bind(input_id)
    .bind(scope.agent_id)
    .bind(historical)
    .fetch_optional(&mut **db)
    .await
    .map_err(storage)?
    .unwrap_or(false))
}

async fn failure_reply_in(
    db: &mut Tx<'_>,
    key: QueueKey,
    scope: &AcceptedScope,
    prepared: &Prepared,
    reason: QueueFailure,
) -> Result<Option<Uuid>, InferenceError> {
    let Some(target) = lock_work_target(db, scope.room_id, scope.requester, prepared.input_id).await? else {
        return Ok(None);
    };
    if target.agent_id != scope.agent_id
        || target.topic_id != scope.topic_id
        || !authorize::lock_any(db, scope.requester, prepared.role_id, &["CHAT_SEND"])
            .await
            .map_err(storage)?
        || !lock_human_dialogue_for_role(db, scope.agent_id, scope.requester, prepared.role_id)
            .await
            .map_err(storage)?
    {
        return Ok(None);
    }
    let label = &prepared.label;
    let text = match prepared.language.as_str() {
        "fr" => format!("Le travail « {label} » n’a pas pu démarrer."),
        "zh" => format!("工作事项“{label}”无法启动。"),
        _ => format!("The Work “{label}” could not start."),
    };
    let detail = match reason {
        QueueFailure::MissingModel(message) => message,
        QueueFailure::ModelUnavailable => match prepared.language.as_str() {
            "fr" => "Aucun modèle compatible n’est disponible.",
            "zh" => "没有可用的兼容模型。",
            _ => "No compatible model is available.",
        },
        QueueFailure::SourceChanged => return Ok(None),
    };
    let text = format!("{text} {detail}");
    match publish_reply(
        db,
        Reply {
            room_id: scope.room_id,
            agent_id: scope.agent_id,
            anchor_id: prepared.input_id,
            text: &text,
            source: ReplySource::Work {
                link_id: key.link_id,
                round_id: key.round_id,
                work_id: key.work_id,
                attempt_count: 0,
            },
        },
    )
    .await
    {
        Ok(message) => Ok(Some(message)),
        Err(InferenceError::Forbidden) => Ok(None),
        Err(error) => Err(error),
    }
}

async fn acknowledge_failure_in(
    db: &mut Tx<'_>,
    key: QueueKey,
    message: Option<Uuid>,
) -> Result<(), InferenceError> {
    let state = if message.is_some() {
        "DELIVERED"
    } else {
        "SKIPPED"
    };
    let changed = sqlx::query(
        "UPDATE public.conversation_work_links SET notification_state=$4,
             notification_message_id=$5,notification_work_attempt_count=0,
             notification_attempt_count=notification_attempt_count+1,notification_error=NULL
         WHERE id=$1 AND work_id=$2 AND round_id=$3 AND notification_state='IDLE'
           AND notification_message_id IS NULL AND coalesce(notification_work_attempt_count,0)=0
           AND notification_lease_token IS NULL AND notification_lease_expires_at IS NULL
           AND EXISTS (SELECT FROM public.work t WHERE t.id=$2 AND t.status='ERROR' AND t.attempt_count=0)",
    )
    .bind(key.link_id)
    .bind(key.work_id)
    .bind(key.round_id)
    .bind(state)
    .bind(message)
    .execute(&mut **db)
    .await
    .map_err(storage)?;
    if changed.rows_affected() != 1 {
        return Err(InferenceError::Forbidden);
    }
    Ok(())
}
