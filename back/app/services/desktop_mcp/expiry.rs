//! Orphaned desktop requests must expire even when no further MCP calls arrive.
use sqlx::PgPool;
use tokio::time::{Duration, MissedTickBehavior};
use tokio_util::sync::CancellationToken;

const BATCH: i64 = 256;

async fn prune(pool: &PgPool) -> Result<(), sqlx::Error> {
    // Bound each transaction after a restart. Another worker, a delivery or
    // an offline notification may already own a row; retry it on the next tick.
    loop {
        let deleted = sqlx::query(
            "WITH expired AS (
                SELECT id FROM public.desktop_mcp_requests
                WHERE expires_at <= statement_timestamp()
                ORDER BY expires_at LIMIT $1 FOR UPDATE SKIP LOCKED
             )
             DELETE FROM public.desktop_mcp_requests r USING expired e WHERE r.id=e.id",
        )
        .bind(BATCH)
        .execute(pool)
        .await?;
        if deleted.rows_affected() < BATCH as u64 {
            return Ok(());
        }
    }
}

pub(crate) async fn serve_desktop_mcp_expiry(pool: PgPool, shutdown: CancellationToken) {
    let mut ticks = tokio::time::interval(Duration::from_secs(30));
    ticks.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            biased;
            _=shutdown.cancelled()=>return,
            _=ticks.tick()=>{}
        }
        tokio::select! {
            biased;
            _=shutdown.cancelled()=>return,
            result=prune(&pool)=>if result.is_err(){
                tracing::warn!("Desktop MCP request expiry failed, retrying on next tick");
            }
        }
    }
}

#[cfg(test)]
#[path = "../tests/desktop_mcp/expiry/mod.rs"]
mod tests;
