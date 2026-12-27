//! Standalone readers resolve the active selection and disabled development
//! samples directly from PostgreSQL on each access. There is no process-local
//! executable generation to rebuild. Only signed withdrawals need a worker.
use super::{catalogue::mirror, provider::ProviderPolicy, registry};
use sqlx::PgPool;
use std::time::Duration;
use tokio::time::{MissedTickBehavior, interval, timeout};
use tokio_util::sync::CancellationToken;

pub(crate) async fn serve_catalogue(pool: PgPool, shutdown: CancellationToken) {
    let policy = match ProviderPolicy::from_env() {
        Ok(policy) if policy.catalogue.is_some() => policy,
        Ok(_) => return shutdown.cancelled().await,
        Err(_) => {
            tracing::warn!("Plugin catalogue configuration unavailable");
            return shutdown.cancelled().await;
        }
    };
    // Persist the previous signed decision before waiting for a remote server.
    // The first remote check also runs immediately on an empty installation.
    tokio::select! {
        biased;
        _=shutdown.cancelled()=>return,
        result=timeout(Duration::from_secs(30),registry::apply_revocations(&pool,policy))=>{
            if !matches!(result,Ok(Ok(()))){
                tracing::warn!("No usable local catalogue or plugin withdrawal not yet committed");
            }
        }
    }
    let mut timer = interval(Duration::from_secs(60));
    timer.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            biased;
            _=shutdown.cancelled()=>return,
            _=timer.tick()=>{}
        }
        tokio::select! {
            biased;
            _=shutdown.cancelled()=>return,
            result=timeout(Duration::from_secs(30),refresh(&pool,policy,mirror::fetch))=>{
                if !matches!(result,Ok(Ok(()))){
                    tracing::warn!("Signed plugin catalogue reconciliation deferred");
                }
            }
        }
    }
}

pub(super) async fn refresh(
    pool: &PgPool,
    policy: &ProviderPolicy,
    fetch: impl AsyncFn(String, Option<usize>) -> Option<Vec<u8>>,
) -> Result<(), registry::Error> {
    // Networking and signature verification occur outside any database lock.
    // Reopen the accepted watermark for publication: a concurrent HTTP refresh
    // may already have advanced it while this response was in flight.
    mirror::snapshot_with(policy, fetch)
        .await
        .map_err(sqlx::Error::Io)?;
    registry::apply_revocations(pool, policy).await
}
