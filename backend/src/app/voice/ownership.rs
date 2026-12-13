//! PostgreSQL ownership of an admitted audio session, including teardown.

use std::time::Duration;

use blake2::{Blake2b, Digest, digest::consts::U8};
use sqlx::{Connection, PgConnection, PgPool};
use tokio::time::{interval, timeout};
use uuid::Uuid;

const RECHECK_INTERVAL: Duration = Duration::from_millis(250);
const DATABASE_TIMEOUT: Duration = Duration::from_secs(5);

fn lock_key(session: Uuid) -> i64 {
    // Same digest size and signed big-endian wire order as Python hashlib.
    // BLAKE2b-8 is not a truncation of BLAKE2b-512.
    let mut hash = Blake2b::<U8>::new();
    hash.update(b"voice-owner:");
    hash.update(session.as_bytes());
    i64::from_be_bytes(hash.finalize().into())
}

/// Keep this guard alive across every transport and engine finalizer. Its
/// dedicated socket is never returned to a pool while owning a session lock.
pub(crate) struct Ownership {
    connection: PgConnection,
    session: Uuid,
}

impl Ownership {
    /// For a freshly allocated UUID, take ownership before publishing the
    /// ACTIVE row. Existing sessions must pass the admission check below.
    pub(super) async fn claim_new(pool: &PgPool, session: Uuid) -> Result<Self, sqlx::Error> {
        timeout(DATABASE_TIMEOUT, async {
            let mut connection = PgConnection::connect_with(&pool.connect_options()).await?;
            sqlx::query("SELECT pg_advisory_lock_shared($1)")
                .bind(lock_key(session))
                .execute(&mut connection)
                .await?;
            Ok(Self {
                connection,
                session,
            })
        })
        .await
        .map_err(|_| sqlx::Error::PoolTimedOut)?
    }

    /// Attempt admission only after acquiring the cross-runtime shared lock.
    /// A concurrent operator can therefore fence the row before a late owner
    /// checks it, or see the lock of an owner who was already admitted.
    pub(crate) async fn acquire(pool: &PgPool, session: Uuid) -> Result<Option<Self>, sqlx::Error> {
        timeout(DATABASE_TIMEOUT, async {
            let mut guard = Self::claim_new(pool, session).await?;
            if active(&mut guard.connection, session).await? {
                Ok(Some(guard))
            } else {
                Ok(None)
            }
        })
        .await
        .map_err(|_| sqlx::Error::PoolTimedOut)?
    }

    /// Race this watcher with live engine/transport work. It fails closed on
    /// database loss or timeout, without releasing ownership before cleanup.
    pub(crate) async fn revoked(&mut self) {
        let mut ticks = interval(RECHECK_INTERVAL);
        loop {
            ticks.tick().await;
            if !matches!(
                timeout(DATABASE_TIMEOUT, active(&mut self.connection, self.session)).await,
                Ok(Ok(true)),
            ) {
                return;
            }
        }
    }
}

async fn active(connection: &mut PgConnection, session: Uuid) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM public.voice_sessions
         WHERE id=$1 AND status='ACTIVE' AND deleted_at IS NULL)",
    )
    .bind(session)
    .fetch_one(connection)
    .await
}

/// Confirm global teardown only after the durable session fence was committed.
/// Probe first, then read the status and teardown error while exclusivity holds.
/// Reading them before the probe could miss an error the last owner just stored.
pub(crate) async fn audio_stopped(pool: &PgPool, session: Uuid) -> Result<bool, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let exclusive = try_exclusive(&mut tx, session).await?;
    let stopped = if exclusive {
        sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM public.voice_sessions
             WHERE id=$1 AND status<>'ACTIVE' AND teardown_error IS NULL)",
        )
        .bind(session)
        .fetch_one(&mut *tx)
        .await?
    } else {
        false
    };
    tx.commit().await?;
    Ok(stopped)
}

pub(super) async fn try_exclusive(
    db: &mut PgConnection,
    session: Uuid,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar("SELECT pg_try_advisory_xact_lock($1)")
        .bind(lock_key(session))
        .fetch_one(db)
        .await
}

#[cfg(test)]
mod tests;
