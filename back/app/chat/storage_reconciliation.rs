//! Hourly standalone maintenance of the historical Chat tree. New uploads
//! use the shared file store whose retirement policy belongs to core.storage.
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;

#[cfg(all(test, target_os = "linux"))]
#[path = "tests/storage_reconciliation/mod.rs"]
mod tests;

#[cfg(target_os = "linux")]
type Error = Box<dyn std::error::Error + Send + Sync>;

#[cfg(target_os = "linux")]
fn disk(error: crate::core::storage::DiskError) -> Error {
    use crate::core::storage::DiskError;
    match error {
        DiskError::Io(error) => error.into(),
        DiskError::Database(error) => error.into(),
        _ => std::io::Error::other("Cannot verify historical Chat storage").into(),
    }
}

#[cfg(target_os = "linux")]
async fn reconcile(pool: &PgPool, root: &std::path::Path) -> Result<usize, Error> {
    use crate::{app::messenger::retained_chat_files, core::storage::chat};
    let path = root.to_path_buf();
    let mut candidates =
        tokio::task::spawn_blocking(move || chat::scan(&path, std::time::SystemTime::now()))
            .await?
            .map_err(disk)?;
    let mut removed = 0;
    while !candidates.is_empty() {
        let mut batch = candidates.split_off(candidates.len().saturating_sub(256));
        let ids = batch
            .iter()
            .filter_map(|entry| entry.id)
            .collect::<Vec<_>>();
        let mut db = pool.acquire().await?;
        let retained = retained_chat_files(&mut db, &ids).await?;
        drop(db);
        batch.retain(|entry| entry.id.is_none_or(|id| !retained.contains(&id)));
        if batch.is_empty() {
            continue;
        }
        let path = root.to_path_buf();
        removed += tokio::task::spawn_blocking(move || chat::remove(&path, &batch))
            .await?
            .map_err(disk)?;
    }
    Ok(removed)
}

#[cfg(target_os = "linux")]
pub(crate) async fn serve(pool: PgPool, shutdown: CancellationToken) {
    let mut interval = tokio::time::interval(std::time::Duration::from_secs(3600));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            biased;
            _ = shutdown.cancelled() => return,
            _ = interval.tick() => {}
        }
        let root = std::path::Path::new("/data/chat");
        tokio::select! {
            biased;
            _ = shutdown.cancelled() => return,
            result = reconcile(&pool, root) => match result {
                Ok(0) => {},
                Ok(removed) => tracing::info!(removed, "Historical Chat storage reconciled"),
                Err(error) => tracing::warn!(%error, "Historical Chat storage reconciliation awaits retry"),
            }
        }
    }
}

#[cfg(not(target_os = "linux"))]
pub(crate) async fn serve(_pool: PgPool, shutdown: CancellationToken) {
    shutdown.cancelled().await;
}
