//! Owns the browser subscription records. Params owns the sealed shared VAPID identity.

use chrono::{DateTime, Utc};
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use crate::core::params::{crypto::Encryption, web_push};

/// Initialize a new installation lazily, never replace the identity of an
/// installed device whose original shared key is missing or unreadable.
pub(super) async fn identity(pool: &PgPool, encryption: &Encryption) -> Option<web_push::Identity> {
    let load = async {
        let safe_to_load: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM public.params WHERE name='WEB_PUSH_VAPID_KEYS')
                OR NOT EXISTS(SELECT FROM public.chat_push_subscriptions)",
        )
        .fetch_one(pool)
        .await?;
        if !safe_to_load {
            return Ok::<_, web_push::Error>(None);
        }
        web_push::load_or_initialize(pool, encryption)
            .await
            .map(Some)
    };
    match tokio::time::timeout(std::time::Duration::from_secs(2), load).await {
        Ok(Ok(identity)) => identity,
        Ok(Err(error)) => {
            tracing::warn!(%error, "Web Push identity unavailable");
            None
        }
        Err(_) => {
            tracing::warn!("Web Push identity lookup timed out");
            None
        }
    }
}

/// A subscription is identified by the original URL spelling, not a URL
/// parser's canonicalized form. Its opaque path and query encode device state.
pub(super) fn endpoint(value: &str) -> Option<&str> {
    let value = value.trim();
    let (scheme, address) = value.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("https")
        || address.starts_with(['/', '\\'])
        || value
            .chars()
            .any(|character| character.is_control() || character == '\\')
    {
        return None;
    }
    let parsed = url::Url::parse(value).ok()?;
    (parsed.host_str().is_some() && parsed.username().is_empty() && parsed.password().is_none())
        .then_some(value)
}

/// JavaScript publishes milliseconds since the epoch, including a possible fraction.
pub(super) fn expiration(milliseconds: f64) -> Option<DateTime<Utc>> {
    // Keep the UTC range accepted by the Python reference and reject overflow.
    if !milliseconds.is_finite() || !(0.0..253_402_300_800_000.0).contains(&milliseconds) {
        return None;
    }
    DateTime::from_timestamp_micros((milliseconds * 1000.0).round_ties_even() as i64)
        .filter(|value| value.timestamp() < 253_402_300_800)
}

fn endpoint_hash(endpoint: &str) -> String {
    hex::encode(Sha256::digest(endpoint.as_bytes()))
}

pub(super) async fn register(
    db: &mut PgConnection,
    encryption: &Encryption,
    user_id: i32,
    endpoint: &str,
    p256dh: &str,
    auth: &str,
    expiration: Option<DateTime<Utc>>,
) -> Result<Uuid, sqlx::Error> {
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO public.chat_push_subscriptions
         (id,user_id,endpoint_hash,endpoint_encrypted,p256dh_encrypted,auth_encrypted,expiration_time)
         VALUES($1,$2,$3,$4,$5,$6,$7)
         ON CONFLICT(endpoint_hash) DO UPDATE SET
         user_id=EXCLUDED.user_id,endpoint_encrypted=EXCLUDED.endpoint_encrypted,
         p256dh_encrypted=EXCLUDED.p256dh_encrypted,auth_encrypted=EXCLUDED.auth_encrypted,
         expiration_time=EXCLUDED.expiration_time,enabled=true,failure_count=0,
         last_failure_at=NULL,updated_at=now()
         RETURNING id",
    )
    .bind(Uuid::new_v4())
    .bind(user_id)
    .bind(endpoint_hash(endpoint))
    .bind(encryption.encrypt(endpoint))
    .bind(encryption.encrypt(p256dh))
    .bind(encryption.encrypt(auth))
    .bind(expiration)
    .fetch_one(&mut *db)
    .await?;

    // The device is reusable across logins, its former owner's queue is not.
    // A worker may already hold a delivery while waiting for this device.
    // Abort the transfer on contention instead of reversing that lock order.
    sqlx::query(
        "WITH stale AS (
             SELECT id FROM public.chat_push_deliveries
             WHERE subscription_id=$1 AND user_id<>$2 AND status IN ('pending','sending')
             FOR UPDATE NOWAIT
         )
         UPDATE public.chat_push_deliveries d SET status='cancelled', locked_at=NULL
         FROM stale WHERE d.id=stale.id",
    )
    .bind(id)
    .bind(user_id)
    .execute(db)
    .await?;
    Ok(id)
}

pub(super) async fn disable(
    db: &mut PgConnection,
    user_id: i32,
    endpoint: &str,
) -> Result<(), sqlx::Error> {
    // Deliberately do not reveal whether the named device belongs to another user.
    sqlx::query(
        "UPDATE public.chat_push_subscriptions SET enabled=false,updated_at=now()
         WHERE user_id=$1 AND endpoint_hash=$2 AND enabled",
    )
    .bind(user_id)
    .bind(endpoint_hash(endpoint))
    .execute(db)
    .await?;
    Ok(())
}
