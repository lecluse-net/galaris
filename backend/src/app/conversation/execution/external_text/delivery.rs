//! One outbound effect per accepted external round. Commit the effect before
//! I/O. A lost sender lease is deliberately never a reason to send again.

use std::time::Duration;

use serde::Deserialize;
use serde_json::Value;
use sqlx::{Postgres, Transaction};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    app::{
        conversation::activity,
        harness::contracts::InferenceError,
        messenger::{external_delivery::resolve_anchor, external_ingress::Scope},
    },
    bridge::{matrix, telegram::live::reply_to_admitted},
    core::http::AppState,
};

use super::{MATRIX_WORKER, WORKER, verify_inputs};

const OWNER: &str = "rust-telegram-delivery";
const MATRIX_OWNER: &str = "rust-matrix-delivery";
type Tx<'a> = Transaction<'a, Postgres>;

#[derive(sqlx::FromRow)]
struct Draft {
    id: Uuid,
    room_id: Uuid,
    expired: bool,
    matrix: bool,
    admission: Value,
    answer: Option<String>,
}

#[derive(Deserialize)]
struct Binding {
    connection: i32,
    service: i32,
    agent: i32,
    inputs: Vec<Uuid>,
}

impl Draft {
    fn target(&self) -> Option<(Scope, Uuid, &str)> {
        let protocol = if self.matrix { "matrix" } else { "telegram" };
        let binding: Binding = serde_json::from_value(self.admission[protocol].clone()).ok()?;
        let source = *binding.inputs.last()?;
        let answer = self.answer.as_deref().filter(|s| !s.trim().is_empty())?;
        Some((
            Scope {
                connection_id: binding.connection,
                service_id: binding.service,
                agent_id: binding.agent,
                protocol,
            },
            source,
            answer,
        ))
    }
}

pub(super) async fn serve(state: AppState, shutdown: CancellationToken) {
    if state.encryption.is_none() {
        return;
    }
    loop {
        let delay = tokio::select! {
            biased;
            _ = shutdown.cancelled() => return,
            result = one(&state,None) => match result {
                Ok(true) => continue,
                Ok(false) => Duration::from_secs(1),
                Err(_) => {
                    tracing::warn!("External conversation delivery transaction failed");
                    Duration::from_secs(5)
                }
            },
        };
        tokio::select! {
            _ = shutdown.cancelled() => return,
            _ = tokio::time::sleep(delay) => {}
        }
    }
}

async fn one(state: &AppState, only: Option<Uuid>) -> Result<bool, sqlx::Error> {
    let Some(key) = state.encryption.as_deref() else {
        return Ok(false);
    };
    let mut tx = state.pool.begin().await?;
    let Some(draft) = sqlx::query_as::<_,Draft>(
        "SELECT r.id,r.room_id,r.delivery_state='SENDING' AS expired,
                a.inference_admission AS admission,a.worker_id=$4 AS matrix,
                CASE WHEN r.execution_result->'success'='true'::jsonb
                     AND jsonb_typeof(r.execution_result->'result')='string'
                     THEN r.execution_result->>'result' END AS answer
         FROM public.conversation_rounds r
         JOIN public.conversation_round_attempts a ON a.round_id=r.id AND a.attempt_number=r.attempt_count
         WHERE ($1::uuid IS NULL OR r.id=$1) AND r.status='SUCCEEDED' AND r.attempt_count=1
           AND a.status='SUCCESS'
           AND ((a.worker_id=$2 AND a.inference_admission ? 'telegram' AND NOT (a.inference_admission ? 'matrix'))
             OR (a.worker_id=$4 AND a.inference_admission ? 'matrix' AND NOT (a.inference_admission ? 'telegram')))
           AND ((r.delivery_state='PENDING' AND NOT r.effect_started AND r.lease_token IS NULL
                 AND r.lease_owner IS NULL AND r.lease_expires_at IS NULL
                 AND r.control_action IS NULL AND NOT r.contact_authorization_pending
                 AND NOT EXISTS (SELECT FROM public.conversation_round_messages l
                                 WHERE l.round_id=r.id AND l.role='output'))
             OR (r.delivery_state='SENDING' AND r.lease_owner=CASE WHEN a.worker_id=$4 THEN $5 ELSE $3 END
                AND r.lease_expires_at<=clock_timestamp()))
         ORDER BY r.finished_at,r.id LIMIT 1 FOR NO KEY UPDATE OF r SKIP LOCKED")
        .bind(only).bind(WORKER).bind(OWNER).bind(MATRIX_WORKER).bind(MATRIX_OWNER).fetch_optional(&mut *tx).await?
        else { return Ok(false); };
    if draft.expired {
        finish(&mut tx, &draft, None).await?;
        tx.commit().await?;
        return Ok(true);
    }

    let verified = match verify_inputs(&mut tx, key, draft.id, &draft.admission).await {
        Ok(()) => true,
        Err(InferenceError::Storage) => {
            return Err(sqlx::Error::Protocol(
                "External input verification failed".into(),
            ));
        }
        Err(_) => false,
    };
    let Some((scope, source, answer)) = draft.target().filter(|_| verified) else {
        finish(&mut tx, &draft, Some(&[])).await?;
        tx.commit().await?;
        return Ok(true);
    };
    if supersede(&mut tx, &draft).await? {
        tx.commit().await?;
        return Ok(true);
    }
    let owner = if draft.matrix { MATRIX_OWNER } else { OWNER };
    let proof = if draft.matrix {
        let anchor = resolve_anchor(&mut tx, scope, source)
            .await
            .map_err(|_| sqlx::Error::Protocol("Matrix anchor verification failed".into()))?;
        Some(
            matrix::admitted_binding(
                &mut tx,
                scope,
                key,
                anchor.room_id(),
                anchor.sender_id(),
                anchor.bot_id(),
            )
            .await
            .map_err(|_| sqlx::Error::Protocol("Matrix account verification failed".into()))?,
        )
    } else {
        None
    };
    let lease = Uuid::new_v4();
    sqlx::query(
        "UPDATE public.conversation_rounds SET delivery_state='SENDING',
       effect_started=true,effect_started_at=clock_timestamp(),lease_token=$2,lease_owner=$3,
       lease_expires_at=clock_timestamp()+interval '2 minutes' WHERE id=$1",
    )
    .bind(draft.id)
    .bind(lease)
    .bind(owner)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;

    let delivery_id = Uuid::new_v5(
        &draft.id,
        format!("galaris:conversation:{}:reply/v1", scope.protocol).as_bytes(),
    );
    let receipts = tokio::time::timeout(Duration::from_secs(110), async {
        if let Some(expected) = proof {
            matrix::reply_to_admitted(state, scope, source, delivery_id, answer, expected)
                .await
                .ok()
        } else {
            reply_to_admitted(state, scope, source, delivery_id, answer)
                .await
                .ok()
        }
    })
    .await
    .ok()
    .flatten()
    .filter(|ids| !ids.is_empty());

    let mut tx = state.pool.begin().await?;
    let owned=sqlx::query_scalar::<_,Uuid>("SELECT id FROM public.conversation_rounds
        WHERE id=$1 AND status='SUCCEEDED' AND delivery_state='SENDING'
          AND lease_token=$2 AND lease_owner=$3 AND lease_expires_at>clock_timestamp() FOR NO KEY UPDATE")
        .bind(draft.id).bind(lease).bind(owner).fetch_optional(&mut *tx).await?;
    if owned.is_some() {
        finish(&mut tx, &draft, receipts.as_deref()).await?;
        tx.commit().await?;
    }
    Ok(true)
}

// Verification holds the canonical room lock shared with incoming admission.
// Only an unclaimed round for the same requester may inherit these inputs.
async fn supersede(tx: &mut Tx<'_>, draft: &Draft) -> Result<bool, sqlx::Error> {
    let Some(next) = sqlx::query_scalar::<_, Uuid>(
        "SELECT n.id FROM public.conversation_rounds n
         JOIN public.conversation_rounds r ON r.room_id=n.room_id
         WHERE r.id=$1 AND n.status='FROZEN' AND n.voice_session_id IS NULL
           AND n.attempt_count=0 AND NOT n.effect_started AND NOT n.response_only
           AND n.encrypted_checkpoint IS NULL AND NOT n.contact_authorization_pending
           AND n.requester_user_id IS NOT DISTINCT FROM r.requester_user_id
           AND n.contact_permission_key IS NOT DISTINCT FROM r.contact_permission_key
         FOR NO KEY UPDATE OF n",
    )
    .bind(draft.id)
    .fetch_optional(&mut **tx)
    .await?
    else {
        return Ok(false);
    };
    super::super::merge_inputs(tx, draft.id, next)
        .await
        .map_err(|_| sqlx::Error::Protocol("External input merge failed".into()))?;
    sqlx::query(
        "UPDATE public.messenger_messages m SET metadata=metadata ||
           jsonb_build_object('rust_external_admitted_round',$2::uuid)
         FROM public.conversation_round_messages l
         WHERE l.round_id=$1 AND l.message_id=m.id AND l.role='input' AND l.consumed_at IS NULL
           AND m.metadata->>'rust_external_admitted_round'=$1::uuid::text",
    )
    .bind(draft.id)
    .bind(next)
    .execute(&mut **tx)
    .await?;
    sqlx::query("UPDATE public.conversation_rounds SET status='SUPERSEDED',delivery_state='SKIPPED' WHERE id=$1")
        .bind(draft.id).execute(&mut **tx).await?;
    activity::notify(tx, draft.room_id, next).await?;
    activity::notify(tx, draft.room_id, draft.id).await?;
    Ok(true)
}

async fn finish(
    tx: &mut Tx<'_>,
    draft: &Draft,
    receipts: Option<&[Uuid]>,
) -> Result<(), sqlx::Error> {
    let status = match receipts {
        None => "UNKNOWN",
        Some([]) => "SKIPPED",
        Some(ids) => {
            sqlx::query("INSERT INTO public.conversation_round_messages
                (round_id,message_id,role,response_sequence,sequence)
                SELECT $1,id,'output',1,pos::int FROM unnest($2::uuid[]) WITH ORDINALITY AS receipt(id,pos)")
                .bind(draft.id).bind(ids).execute(&mut **tx).await?;
            "DELIVERED"
        }
    };
    sqlx::query(
        "UPDATE public.conversation_round_messages SET consumed_at=clock_timestamp()
        WHERE round_id=$1 AND role='input' AND consumed_at IS NULL",
    )
    .bind(draft.id)
    .execute(&mut **tx)
    .await?;
    sqlx::query(
        "UPDATE public.conversation_rounds SET delivery_state=$2,lease_token=NULL,
        lease_owner=NULL,lease_expires_at=NULL,
        last_error=CASE WHEN $2='UNKNOWN' THEN $3 END WHERE id=$1",
    )
    .bind(draft.id)
    .bind(status)
    .bind(if draft.matrix {
        "Matrix delivery unconfirmed"
    } else {
        "Telegram delivery unconfirmed"
    })
    .execute(&mut **tx)
    .await?;
    activity::notify(tx, draft.room_id, draft.id).await
}

#[cfg(test)]
mod matrix_tests;
#[cfg(test)]
mod tests;
