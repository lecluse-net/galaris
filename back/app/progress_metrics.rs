//! Low-cardinality pressure and progress samples for standalone operation.
//! Only engine, kind and relation labels and aggregate values reach tracing.
use sqlx::{PgConnection, PgPool};
use std::time::Duration;
use tokio::time::{MissedTickBehavior, interval, timeout};
use tokio_util::sync::CancellationToken;

#[cfg(test)]
mod tests;

const WORK: &str = include_str!("progress_metrics/work.sql");
const PROCESS: &str = include_str!("progress_metrics/process.sql");
const NOTIFICATION: &str = include_str!("progress_metrics/notification.sql");
// The labels are fixed by the inner queries. Only two process engines and
// two notification kinds cross the wire, even for a large execution history.
const PROGRESS: &str = concat!(
    "SELECT w.*, (SELECT json_agg(p ORDER BY p.engine) FROM (",
    include_str!("progress_metrics/process.sql"),
    ") p) AS processes, (SELECT json_agg(n ORDER BY n.kind) FROM (",
    include_str!("progress_metrics/notification.sql"),
    ") n) AS notifications FROM (",
    include_str!("progress_metrics/work.sql"),
    ") w"
);
const STORAGE: &str = "SELECT c.relname::text AS relation, pg_total_relation_size(c.oid) AS bytes,
        trunc(greatest(c.reltuples,0))::bigint AS estimated_rows
    FROM pg_catalog.pg_class c JOIN pg_catalog.pg_namespace n ON n.oid=c.relnamespace
    WHERE n.nspname='public' AND c.relkind IN ('r','m')";

#[derive(Debug, sqlx::FromRow)]
struct Storage {
    relation: String,
    // A concurrent DROP can remove a relation after the catalogue scan.
    bytes: Option<i64>,
    estimated_rows: i64,
}

#[derive(Debug, PartialEq, sqlx::FromRow)]
struct Work {
    oldest_ready: f64,
    expired: i64,
}

#[derive(Debug, PartialEq, sqlx::FromRow, serde::Deserialize)]
struct Process {
    engine: String,
    pending: i64,
    oldest_pending: f64,
    uncertain: i64,
    oldest_observation: f64,
}

#[derive(Debug, PartialEq, sqlx::FromRow, serde::Deserialize)]
struct Notification {
    kind: String,
    oldest: f64,
    uncertain: i64,
}

#[derive(sqlx::FromRow)]
struct Progress {
    #[sqlx(flatten)]
    work: Work,
    #[sqlx(json)]
    processes: Vec<Process>,
    #[sqlx(json)]
    notifications: Vec<Notification>,
}

#[cfg(target_os = "linux")]
fn temporary_free_bytes() -> Option<u64> {
    use std::{ffi::CString, mem::MaybeUninit, os::unix::ffi::OsStrExt};
    let path = CString::new(std::env::temp_dir().as_os_str().as_bytes()).ok()?;
    let mut usage = MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: path is a live NUL-terminated string and the output has the
    // platform's statvfs layout. Only read it after a successful system call.
    if unsafe { libc::statvfs(path.as_ptr(), usage.as_mut_ptr()) } != 0 {
        return None;
    }
    // SAFETY: statvfs initialized the structure on success.
    let usage = unsafe { usage.assume_init() };
    // Both integer widths depend on the target architecture.
    (usage.f_bavail as u64).checked_mul(usage.f_frsize as u64)
}

fn pool_pressure(pool: &PgPool) -> (usize, u32) {
    // Pool growth and release need not be atomic with these two observations.
    (
        (pool.size() as usize).saturating_sub(pool.num_idle()),
        pool.options().get_max_connections(),
    )
}

async fn pressure(pool: &PgPool) {
    let (db_pool_checked_out, db_pool_capacity) = pool_pressure(pool);
    // Rust renderers use separate admission semaphores. There is no global
    // buffered I/O budget to sample, so do not report artificial zero gauges.
    #[cfg(target_os = "linux")]
    let temporary_filesystem_free_bytes = tokio::task::spawn_blocking(temporary_free_bytes)
        .await
        .ok()
        .flatten();
    #[cfg(not(target_os = "linux"))]
    let temporary_filesystem_free_bytes: Option<u64> = None;
    tracing::info!(
        target: "galaris::metrics",
        db_pool_checked_out, db_pool_capacity, temporary_filesystem_free_bytes,
        "runtime-pressure"
    );
}

async fn progress(db: &mut PgConnection) {
    let (work, processes, notifications) = match sqlx::query_as::<_, Progress>(PROGRESS)
        .fetch_one(&mut *db)
        .await
    {
        Ok(row) => (Ok(row.work), Ok(row.processes), Ok(row.notifications)),
        // Preserve the remaining gauges when one source is unavailable.
        Err(_) => (
            sqlx::query_as::<_, Work>(WORK).fetch_one(&mut *db).await,
            sqlx::query_as::<_, Process>(PROCESS).fetch_all(&mut *db).await,
            sqlx::query_as::<_, Notification>(NOTIFICATION).fetch_all(db).await,
        ),
    };
    match work {
        Ok(row) => {
            tracing::info!(
                target: "galaris::metrics",
                work_oldest_ready_seconds = row.oldest_ready,
                work_expired_leases = row.expired,
                "work-progress"
            )
        }
        Err(_) => tracing::warn!("Work progress gauges unavailable"),
    }
    match processes {
        Ok(rows) => {
            for row in rows {
                tracing::info!(
                    target: "galaris::metrics",
                    engine = %row.engine,
                    process_pending_jobs = row.pending,
                    process_oldest_pending_seconds = row.oldest_pending,
                    process_unknown_runs = row.uncertain,
                    process_oldest_observation_seconds = row.oldest_observation,
                    "process-progress"
                );
            }
        }
        Err(_) => tracing::warn!("Process progress gauges unavailable"),
    }
    match notifications {
        Ok(rows) => {
            for row in rows {
                tracing::info!(
                    target: "galaris::metrics",
                    kind = %row.kind,
                    conversation_oldest_notification_seconds = row.oldest,
                    conversation_unknown_notifications = row.uncertain,
                    "notification-progress"
                );
            }
        }
        Err(_) => tracing::warn!("Notification progress gauges unavailable"),
    }
}

async fn sample(pool: &PgPool) {
    pressure(pool).await;
    // Do not wait behind foreground consumers when the pool is saturated.
    if pool.num_idle() == 0 && pool.size() >= pool.options().get_max_connections() {
        return;
    }
    if let Ok(mut db) = pool.acquire().await {
        progress(&mut db).await;
    }
}

pub(crate) async fn serve(pool: PgPool, shutdown: CancellationToken) {
    periodic(pool, shutdown, Duration::from_secs(10), sample).await;
}

async fn storage(pool: &PgPool) {
    match sqlx::query_as::<_, Storage>(STORAGE).fetch_all(pool).await {
        Ok(rows) => {
            for row in rows {
                if let Some(size) = row.bytes {
                    tracing::info!(
                        target: "galaris::metrics",
                        table = %row.relation,
                        db_relation_storage_bytes = size,
                        db_relation_estimated_rows = row.estimated_rows,
                        "database-storage"
                    );
                }
            }
        }
        Err(_) => tracing::warn!("Database storage gauges unavailable"),
    }
}

pub(crate) async fn serve_storage(pool: PgPool, shutdown: CancellationToken) {
    periodic(pool, shutdown, Duration::from_secs(3600), storage).await;
}

async fn periodic(
    pool: PgPool,
    shutdown: CancellationToken,
    period: Duration,
    job: impl AsyncFn(&PgPool),
) {
    let mut timer = interval(period);
    timer.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            biased;
            _=shutdown.cancelled()=>break,
            _=timer.tick()=>{}
        }
        tokio::select! {
            biased;
            _=shutdown.cancelled()=>break,
            result=timeout(Duration::from_secs(10),job(&pool))=>{
                if result.is_err(){tracing::warn!("Progress sampling exceeded its deadline");}
            }
        }
    }
}
