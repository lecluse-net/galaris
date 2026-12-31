use std::sync::Arc;
use tokio::sync::Notify;
use sqlx::{PgPool, postgres::PgListener};
use serde_json::Value;
use sqlx::PgConnection;

pub const CHANNEL: &str = "galaris_realtime";
// pg_notify on the bundled PostgreSQL server requires fewer than 8000 bytes.
pub const MAX_NOTICE_BYTES: usize = 7999;

/// PostgreSQL queues the notice until commit. Rollbacks and retried reads
/// cannot advertise an uncommitted resource. Keep sensitive data out of this
/// channel, which carries only internal journal invalidations.
/// A long projection belongs in the event policy, loaded from its authorized
/// resource reference after commit. Oversized notices are rejected, not lost.
pub async fn notify(
    db: &mut PgConnection,
    name: &str,
    room: Option<&str>,
    data: Value,
) -> Result<(), sqlx::Error> {
    let payload = encode_notice(name, room, data)?;
    sqlx::query("SELECT pg_catalog.pg_notify($1,$2)")
        .bind(CHANNEL)
        .bind(payload)
        .execute(db)
        .await?;
    Ok(())
}

pub fn encode_notice(name: &str, room: Option<&str>, data: Value) -> Result<String, sqlx::Error> {
    let payload = serde_json::to_string(&serde_json::json!({"name": name, "room": room, "data": data}))
    .map_err(|error| sqlx::Error::Encode(Box::new(error)))?;
    if payload.len() > MAX_NOTICE_BYTES {
        return Err(sqlx::Error::Encode(Box::new(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "Realtime notice exceeds the relay limit. Publish a resource reference instead.",
        ))));
    }
    Ok(payload)
}

/// Internal change signals share the listener connection. Dedicated channels
/// and reserved realtime notices both bypass client delivery.
#[derive(Clone)]
pub enum Wakeup {
    // None marks the start or end of an uninterrupted LISTEN interval.
    Channel(&'static str, Arc<dyn Fn(Option<&str>) + Send + Sync>),
    Notice(&'static str, Arc<Notify>),
    // An observer cannot consume a client invalidation. None means resync.
    Observer(fn(&PgPool, Option<(&str, &Value)>), fn(&PgPool, bool)),
}

/// Connect all channels before enabling any observer.
pub async fn listen(pool: &PgPool, wakeups: &[Wakeup]) -> Result<PgListener, sqlx::Error> {
    let mut listener = PgListener::connect_with(pool).await?;
    listener.listen(CHANNEL).await?;
    // Establish every subscription before switching any consumer online.
    // A failure part-way through must leave all caches disabled.
    for wakeup in wakeups {
        if let Wakeup::Channel(channel, _) = wakeup {
            listener.listen(channel).await?;
        }
    }
    for wakeup in wakeups {
        if let Wakeup::Observer(_, connected) = wakeup {
            connected(pool, true);
        }
    }
    for wakeup in wakeups {
        // Catch commits between the initial read (or disconnection) and LISTEN.
        match wakeup {
            Wakeup::Channel(_, wake) => wake(None),
            Wakeup::Notice(_, signal) => signal.notify_one(),
            Wakeup::Observer(observe, _) => observe(pool, None),
        }
    }
    Ok(listener)
}

pub fn disconnected(pool: &PgPool, wakeups: &[Wakeup]) {
    for wakeup in wakeups {
        if let Wakeup::Observer(_, connected) = wakeup {
            connected(pool, false);
        }
    }
    // Stream readers and result waiters must stop trusting their
    // in-memory cursors even if PostgreSQL stays unreachable.
    for wakeup in wakeups {
        if let Wakeup::Channel(_, wake) = wakeup {
            wake(None);
        }
    }
}
