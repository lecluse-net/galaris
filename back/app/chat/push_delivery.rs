//! Durable state for native Chat Web Push. The Messenger journal is the source.

use std::sync::OnceLock;

use chrono::{DateTime, Utc};
use futures_util::future::BoxFuture;
use socketioxide::SocketIo;
use sqlx::{FromRow, PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::{
    app::{
        agent::dialogue::lock_role_contact,
        messenger::native_events::{self, NewMessage},
    },
    core::{authorize, params, websocket},
};

type Tx<'a> = Transaction<'a, Postgres>;
const MAX_ATTEMPTS: i32 = 8;
const BATCH_SIZE: i64 = 20;
static SOCKETS: OnceLock<SocketIo> = OnceLock::new();
const READY: &str = "(status='pending' AND available_at<=statement_timestamp())
              OR (status='sending' AND (locked_at IS NULL OR locked_at<=statement_timestamp()-interval '5 minutes'))";

/// Composition must leave this uninstalled until the delivery worker can send
/// and check display presence. Merely loading the module queues nothing.
pub(crate) fn install_native_commit_observer() -> Result<(), &'static str> {
    native_events::install(enqueue_native_message)
}

/// Bind the existing live view once the socket layer has been attached.
/// Before the attach, background producers still queue against an empty view.
pub(crate) fn set_native_push_sockets(io: SocketIo) -> Result<(), &'static str> {
    SOCKETS
        .set(io)
        .map_err(|_| "A native Chat Push socket observer is already registered")
}

fn enqueue_native_message<'db, 'tx>(
    db: &'db mut Tx<'tx>,
    message: NewMessage,
) -> BoxFuture<'db, Result<(), sqlx::Error>> {
    Box::pin(async move {
        let visible = SOCKETS.get().map_or_else(Vec::new, |io| {
            websocket::displaying_users(io, &format!("ChatRoom:{}", message.room))
        });
        enqueue_except(db, message.room, message.message, &visible)
            .await
            .map(|_| ())
    })
}

/// Called in the same transaction that publishes a new canonical message.
/// A rollback discards both records; a receiver need not observe PG NOTIFY.
#[cfg(test)]
pub(super) async fn enqueue(
    db: &mut Tx<'_>,
    room: Uuid,
    message: Uuid,
) -> Result<u64, sqlx::Error> {
    enqueue_except(db, room, message, &[]).await
}

pub(super) async fn enqueue_except(
    db: &mut Tx<'_>,
    room: Uuid,
    message: Uuid,
    visible: &[i32],
) -> Result<u64, sqlx::Error> {
    let delay = params::stored_value_in(&mut **db, "WEB_PUSH_DELAY_SECONDS")
        .await?
        .and_then(|value| value.parse::<f64>().ok())
        .filter(|value| (1.0..=30.0).contains(value))
        .unwrap_or(3.0);
    let queued = sqlx::query(include_str!("push_delivery/enqueue.sql"))
        .bind(room)
        .bind(message)
        .bind(delay)
        .bind(visible)
        .execute(&mut **db)
        .await?
        .rows_affected();
    if queued > 0 {
        crate::core::websocket::notify(db, "push.wake", None, serde_json::Value::Null).await?;
    }
    Ok(queued)
}

#[derive(Clone, Debug, Eq, FromRow, PartialEq)]
pub(super) struct Claim {
    pub id: Uuid,
    pub attempts: i32,
    pub locked_at: DateTime<Utc>,
}

/// Inspect the queue once, including crash leases. Use the database clock
/// for eligibility even if the worker's wall clock differs from PostgreSQL.
pub(super) async fn next_delay(pool: &PgPool) -> Result<Option<std::time::Duration>, sqlx::Error> {
    let (due, now) = sqlx::query_as::<_, (Option<DateTime<Utc>>, DateTime<Utc>)>(
        "SELECT min(CASE WHEN status='pending' THEN available_at
                    ELSE coalesce(locked_at+interval '5 minutes',statement_timestamp()) END),
                statement_timestamp()
         FROM public.chat_push_deliveries WHERE status IN ('pending','sending')",
    )
    .fetch_one(pool)
    .await?;
    Ok(due.map(|time| (time - now).to_std().unwrap_or_default()))
}

/// Each attempt fences stale workers using both the attempt and start time.
/// Recover crash leases without ever reopening a terminal delivery.
pub(super) async fn claim(db: &mut Tx<'_>) -> Result<Vec<Claim>, sqlx::Error> {
    sqlx::query_as(&format!(
        "WITH ready AS (
           SELECT id FROM public.chat_push_deliveries
           WHERE {READY}
           ORDER BY available_at,created_at,id LIMIT $2 FOR UPDATE SKIP LOCKED
         ), claimed AS (
           UPDATE public.chat_push_deliveries d
           SET status=CASE WHEN d.attempts<$1 THEN 'sending' ELSE 'failed' END,
               attempts=CASE WHEN d.attempts<$1 THEN d.attempts+1 ELSE d.attempts END,
               locked_at=CASE WHEN d.attempts<$1 THEN statement_timestamp() ELSE NULL END,
               last_error=CASE WHEN d.attempts<$1 THEN d.last_error ELSE 'Web Push attempt limit reached' END
           FROM ready WHERE d.id=ready.id RETURNING d.id,d.attempts,d.locked_at,d.status
         ) SELECT id,attempts,locked_at FROM claimed WHERE status='sending'",
    ))
    .bind(MAX_ATTEMPTS)
    .bind(BATCH_SIZE)
    .fetch_all(&mut **db)
    .await
}

/// No provider attempt took place. An unavailable or concurrently replaced
/// signer must not consume the device's network retry allowance.
pub(super) async fn defer_identity(db: &mut Tx<'_>, claim: &Claim) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE public.chat_push_deliveries SET status='pending',locked_at=NULL,attempts=attempts-1,
           available_at=statement_timestamp()+interval '2 seconds'
         WHERE id=$1 AND status='sending' AND attempts=$2 AND locked_at=$3
           AND locked_at>statement_timestamp()-interval '5 minutes'")
        .bind(claim.id).bind(claim.attempts).bind(claim.locked_at).execute(&mut **db).await?;
    Ok(())
}

/// Keep these sealed values out of Debug and out of any diagnostics. The
/// provider transport opens them only after a live authority check.
#[derive(FromRow)]
pub(super) struct Dispatch {
    pub user_id: i32,
    pub room_id: Uuid,
    pub message_id: Uuid,
    pub agent_id: i32,
    pub label: String,
    pub sender: Option<String>,
    pub text: String,
    pub show_preview: bool,
    pub endpoint_encrypted: String,
    pub p256dh_encrypted: String,
    pub auth_encrypted: String,
}

/// Resolve the current device, unread cursor and authority from PostgreSQL.
/// Keep the same transaction until the caller cancels or settles. A worker
/// must additionally recheck live display presence before invoking its sender.
pub(super) async fn prepare(
    db: &mut Tx<'_>,
    claim: &Claim,
) -> Result<Option<Dispatch>, sqlx::Error> {
    let row: Option<Dispatch> = sqlx::query_as(include_str!("push_delivery/prepare.sql"))
        .bind(claim.id)
        .bind(claim.attempts)
        .bind(claim.locked_at)
        .fetch_optional(&mut **db)
        .await?;
    let Some(row) = row else { return Ok(None) };

    // The global dialogue privilege must belong to a role that can also use
    // Chat; never combine two different delegated roles to authorize a push.
    let roles = authorize::lock_roles_for(db, row.user_id, "CHAT_ACCESS").await?;
    if roles.is_empty() || !lock_role_contact(db, row.agent_id, row.user_id, &roles).await? {
        return Ok(None);
    }
    Ok(Some(row))
}

/// Only classified outcomes are persisted. Provider bodies, destinations,
/// device keys and signed headers are not suitable for error storage.
#[derive(Clone, Copy)]
pub(super) enum Outcome {
    Cancelled,
    Sent,
    Gone,
    Retryable,
    Unknown,
    Rejected,
    TooLarge,
}

pub(super) async fn finish(
    db: &mut Tx<'_>,
    claim: &Claim,
    outcome: Outcome,
) -> Result<bool, sqlx::Error> {
    let (state, error, delay) = match outcome {
        Outcome::Cancelled => ("cancelled", None, 0),
        Outcome::Sent => ("sent", None, 0),
        Outcome::Gone => ("cancelled", Some("Web Push device is gone"), 0),
        Outcome::Unknown => ("failed", Some("Web Push delivery outcome unknown"), 0),
        Outcome::TooLarge | Outcome::Rejected => ("failed", Some("Web Push rejected"), 0),
        Outcome::Retryable if claim.attempts < MAX_ATTEMPTS => (
            "pending",
            Some("Web Push delivery temporarily unavailable"),
            2_i32.pow(claim.attempts.clamp(1, MAX_ATTEMPTS) as u32),
        ),
        Outcome::Retryable => ("failed", Some("Web Push attempt limit reached"), 0),
    };
    let device: Option<(Uuid, i32)> = sqlx::query_as(
        "UPDATE public.chat_push_deliveries SET status=$4,locked_at=NULL,last_error=$5,
           available_at=CASE WHEN $4='pending' THEN statement_timestamp()+make_interval(secs=>$6::integer) ELSE available_at END,
           delivered_at=CASE WHEN $4='sent' THEN statement_timestamp() ELSE delivered_at END
         WHERE id=$1 AND status='sending' AND attempts=$2 AND locked_at=$3
           AND locked_at>statement_timestamp()-interval '5 minutes'
         RETURNING subscription_id,user_id",
    )
    .bind(claim.id).bind(claim.attempts).bind(claim.locked_at)
    .bind(state).bind(error).bind(delay)
    .fetch_optional(&mut **db).await?;
    let Some((device, user)) = device else {
        return Ok(false);
    };
    let update = match outcome {
        Outcome::Cancelled => return Ok(true),
        Outcome::Sent => "UPDATE public.chat_push_subscriptions SET failure_count=0,
             last_success_at=statement_timestamp(),last_failure_at=NULL WHERE id=$1 AND user_id=$2",
        Outcome::Gone => "UPDATE public.chat_push_subscriptions SET enabled=false,
             failure_count=least(failure_count::bigint+1,2147483647)::integer,last_failure_at=statement_timestamp() WHERE id=$1 AND user_id=$2",
        Outcome::Retryable | Outcome::Unknown | Outcome::TooLarge | Outcome::Rejected => "UPDATE public.chat_push_subscriptions
             SET failure_count=least(failure_count::bigint+1,2147483647)::integer,last_failure_at=statement_timestamp() WHERE id=$1 AND user_id=$2",
    };
    sqlx::query(update)
        .bind(device)
        .bind(user)
        .execute(&mut **db)
        .await?;
    Ok(true)
}

#[cfg(test)]
pub(super) mod tests;
