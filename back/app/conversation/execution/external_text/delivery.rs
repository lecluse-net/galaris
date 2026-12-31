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
        conversation::activity, inference::contracts::InferenceError,
        messenger::external_ingress::Scope,
    },
    bridge::{matrix, nextcloud::talk, one_bot, telegram::live::reply_to_admitted, whatsapp},
    core::http::AppState,
};

use super::{CHANNELS, binding, workers};

type Tx<'a> = Transaction<'a, Postgres>;

#[derive(sqlx::FromRow)]
struct Draft {
    id: Uuid,
    room_id: Uuid,
    expired: bool,
    platform: String,
    owner: String,
    admission: Value,
    outcome: Value,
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
        let protocol = super::Channel::from_platform(&self.platform).ok()?.protocol;
        let binding: Binding = serde_json::from_value(self.admission[protocol].clone()).ok()?;
        let source = *binding.inputs.last()?;
        if self.outcome["success"] != true {
            return None;
        }
        let answer = self.outcome["result"]
            .as_str()
            .filter(|s| !s.trim().is_empty())?;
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
    let mut clock = crate::app::signals::CHAT.clock(Duration::from_secs(1));
    loop {
        tokio::select! {
            biased;
            _ = shutdown.cancelled() => return,
            result = async {
                let Some(_permit) = crate::core::health::rollout::enter() else { return Ok(false) };
                one(&state,None).await
            } => match result {
                Ok(true) => continue,
                Ok(false) => (),
                Err(_) => {
                    tracing::warn!("External conversation delivery transaction failed");
                    clock.after(Duration::from_secs(5));
                }
            },
        };
        clock.deadline(sqlx::query_scalar("SELECT min(lease_expires_at) FROM public.conversation_rounds
            WHERE status='SUCCEEDED' AND delivery_state='SENDING' AND attempt_count=1").fetch_one(&state.pool).await);
        tokio::select! {
            _ = shutdown.cancelled() => return,
            _ = clock.tick() => {}
        }
    }
}

async fn one(state: &AppState, only: Option<Uuid>) -> Result<bool, sqlx::Error> {
    let Some(key) = state.encryption.as_deref() else {
        return Ok(false);
    };
    let mut tx = state.pool.begin().await?;
    let Some(mut draft) = sqlx::query_as::<_,Draft>(
        "SELECT r.id,r.room_id,r.delivery_state='SENDING' AS expired,
                a.inference_admission AS admission,channel.platform,channel.owner,
                coalesce(r.execution_result,'{}'::jsonb) AS outcome
         FROM public.conversation_rounds r
         JOIN public.conversation_round_attempts a ON a.round_id=r.id AND a.attempt_number=r.attempt_count
         JOIN unnest($2::text[], $3::text[], $4::text[]) channel(worker,platform,owner)
           ON channel.worker=a.worker_id AND a.inference_admission ? channel.platform
         WHERE ($1::uuid IS NULL OR r.id=$1) AND r.status='SUCCEEDED' AND r.attempt_count=1
           AND a.status='SUCCESS'
           AND NOT (a.inference_admission ?| array_remove($3::text[], channel.platform))
           AND ((r.delivery_state='PENDING' AND NOT r.effect_started AND r.lease_token IS NULL
                 AND r.lease_owner IS NULL AND r.lease_expires_at IS NULL
                 AND r.control_action IS NULL AND NOT r.contact_authorization_pending
                 AND NOT EXISTS (SELECT FROM public.conversation_round_messages l
                                 WHERE l.round_id=r.id AND l.role='output'))
             OR (r.delivery_state='SENDING' AND r.lease_owner=channel.owner
                AND r.lease_expires_at<=clock_timestamp()))
         ORDER BY r.finished_at,r.id LIMIT 1 FOR NO KEY UPDATE OF r SKIP LOCKED")
        .bind(only).bind(workers().as_slice()).bind(CHANNELS.map(|c|c.protocol).as_slice())
        .bind(CHANNELS.map(|c|c.owner).as_slice()).fetch_optional(&mut *tx).await?
        else { return Ok(false); };
    if draft.expired {
        finish(&mut tx, &draft, Delivery::Unconfirmed).await?;
        tx.commit().await?;
        return Ok(true);
    }

    let verified = match binding::capture(&mut tx, key, draft.id).await {
        Ok(inputs)
            if inputs.channel.protocol == draft.platform
                && draft.admission[inputs.channel.protocol] == inputs.proof =>
        {
            Some(inputs.account)
        }
        Err(InferenceError::Storage) => {
            return Err(sqlx::Error::Protocol(
                "External input verification failed".into(),
            ));
        }
        _ => None,
    };
    if verified.is_some()
        && let Err(error) = super::projection::hydrate(&mut tx, draft.id, &mut draft.outcome).await
    {
        // A missing or mismatched file cannot authorize an outbound effect.
        // Retire that delivery so other rooms and channels can still advance.
        if !matches!(error, sqlx::Error::Protocol(_)) {
            return Err(error);
        }
        finish(&mut tx, &draft, Delivery::Unavailable).await?;
        tx.commit().await?;
        tracing::warn!(round=%draft.id, "External conversation result unavailable");
        return Ok(true);
    }
    let Some(((scope, source, answer), expected)) = draft.target().zip(verified) else {
        finish(&mut tx, &draft, Delivery::Skipped).await?;
        tx.commit().await?;
        return Ok(true);
    };
    if supersede(&mut tx, &draft).await? {
        tx.commit().await?;
        return Ok(true);
    }
    let owner = &draft.owner;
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
    let dispatch = async {
        match scope.protocol {
            "matrix" => {
                matrix::reply_to_admitted(state, scope, source, delivery_id, answer, expected)
                    .await
                    .ok()
            }
            "whatsapp" => {
                whatsapp::reply_to_admitted(state, scope, source, delivery_id, answer, expected)
                    .await
                    .ok()
            }
            "nextcloud_talk" => {
                talk::reply_to_admitted(state, scope, source, delivery_id, answer, expected)
                    .await
                    .ok()
            }
            "one_bot" => {
                one_bot::reply_to_admitted(state, scope, source, delivery_id, answer, expected)
                    .await
                    .ok()
            }
            "telegram" => {
                reply_to_admitted(state, scope, source, delivery_id, answer, Some(expected))
                    .await
                    .ok()
            }
            _ => None,
        }
    };
    tokio::pin!(dispatch);
    // Keep ownership during a slow bridge call. A lost lease or uncertain
    // acknowledgement is reconciled as UNKNOWN, never sent a second time.
    let mut renewal = tokio::time::interval(Duration::from_secs(40));
    renewal.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    renewal.tick().await;
    let receipts = loop {
        tokio::select! {
            result = &mut dispatch => break result,
            _ = renewal.tick() => {
                let renewed = sqlx::query(
                    "UPDATE public.conversation_rounds SET lease_expires_at=clock_timestamp()+interval '2 minutes'
                     WHERE id=$1 AND status='SUCCEEDED' AND delivery_state='SENDING'
                       AND lease_token=$2 AND lease_owner=$3 AND lease_expires_at>clock_timestamp()"
                ).bind(draft.id).bind(lease).bind(owner).execute(&state.pool).await?;
                if renewed.rows_affected() != 1 {
                    return Ok(true);
                }
            }
        }
    }
    // OneBot returns an empty receipt only for a group member who left
    // before dispatch. A lost acknowledgement still yields UNKNOWN.
    .filter(|ids| !ids.is_empty() || scope.protocol == "one_bot");

    let mut tx = state.pool.begin().await?;
    let owned=sqlx::query_scalar::<_,Uuid>("SELECT id FROM public.conversation_rounds
        WHERE id=$1 AND status='SUCCEEDED' AND delivery_state='SENDING'
          AND lease_token=$2 AND lease_owner=$3 AND lease_expires_at>clock_timestamp() FOR NO KEY UPDATE")
        .bind(draft.id).bind(lease).bind(owner).fetch_optional(&mut *tx).await?;
    if owned.is_some() {
        let delivery = match receipts.as_deref() {
            None => Delivery::Unconfirmed,
            Some([]) => Delivery::Skipped,
            Some(ids) => Delivery::Confirmed(ids),
        };
        finish(&mut tx, &draft, delivery).await?;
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

enum Delivery<'a> {
    Unconfirmed,
    Skipped,
    Unavailable,
    Confirmed(&'a [Uuid]),
}

async fn finish(tx: &mut Tx<'_>, draft: &Draft, delivery: Delivery<'_>) -> Result<(), sqlx::Error> {
    let (status, error) = match delivery {
        Delivery::Unconfirmed => (
            "UNKNOWN",
            Some(match draft.platform.as_str() {
                "matrix" => "Matrix delivery unconfirmed",
                "telegram" => "Telegram delivery unconfirmed",
                "whatsapp" => "WhatsApp delivery unconfirmed",
                "nextcloud_talk" => "Talk delivery unconfirmed",
                _ => "OneBot delivery unconfirmed",
            }),
        ),
        Delivery::Skipped => ("SKIPPED", None),
        Delivery::Unavailable => ("SKIPPED", Some("External conversation result unavailable")),
        Delivery::Confirmed(ids) => {
            sqlx::query("INSERT INTO public.conversation_round_messages
                (round_id,message_id,role,response_sequence,sequence)
                SELECT $1,id,'output',1,pos::int FROM unnest($2::uuid[]) WITH ORDINALITY AS receipt(id,pos)")
                .bind(draft.id).bind(ids).execute(&mut **tx).await?;
            ("DELIVERED", None)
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
        last_error=$3 WHERE id=$1",
    )
    .bind(draft.id)
    .bind(status)
    .bind(error)
    .execute(&mut **tx)
    .await?;
    activity::notify(tx, draft.room_id, draft.id).await
}

#[cfg(test)]
#[path = "../../tests/execution/external_text/delivery/matrix_tests.rs"]
mod matrix_tests;
#[cfg(test)]
#[path = "../../tests/execution/external_text/delivery/mod.rs"]
mod tests;
