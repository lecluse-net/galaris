use std::{path::PathBuf, time::Duration};

use sqlx::PgPool;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::core::storage::{DiskIdentity, bind_writable_legacy_root, configured_file_root};

use super::{
    LegacyCleanup, ManagedCleanup, legacy_cleanup::process_bound_legacy_cleanup, process_managed_cleanup,
};

#[derive(Clone)]
pub(crate) struct CleanupRoots {
    pub(crate) legacy: PathBuf,
    pub(crate) managed: PathBuf,
    pub(crate) legacy_binding: Option<Uuid>,
}

impl CleanupRoots {
    pub(crate) async fn open(pool: &PgPool, legacy: PathBuf) -> Result<Self, &'static str> {
        let managed = configured_file_root().ok_or("Memory cleanup requires a managed FileStore")?;
        if legacy == std::path::Path::new("/")
            || legacy.starts_with(&managed)
            || managed.starts_with(&legacy)
        {
            return Err("Memory cleanup requires separate legacy and managed mounts");
        }
        let identity = {
            let mut db = pool
                .acquire()
                .await
                .map_err(|_| "FileStore database unavailable")?;
            DiskIdentity::select(&mut db, &managed)
                .await
                .map_err(|_| "Managed Memory cleanup FileStore is not registered")?
        };
        identity
            .check_writable()
            .await
            .map_err(|_| "Managed FileStore must be writable and match its registered identity")?;
        let legacy_binding = bind_legacy(pool, legacy.clone()).await?;
        Ok(Self { legacy, managed, legacy_binding: Some(legacy_binding) })
    }

    pub(crate) async fn process_legacy(
        &self,
        pool: &PgPool,
        job: Option<Uuid>,
    ) -> Result<LegacyCleanup, sqlx::Error> {
        process_bound_legacy_cleanup(pool, &self.legacy, job, self.legacy_binding).await
    }

    /// Attempt this request's durable receipts after commit. A failed
    /// attempt or shutdown leaves the same receipt available for replay.
    pub(crate) async fn process_committed(
        &self,
        pool: &PgPool,
        shutdown: &CancellationToken,
        legacy: Vec<Uuid>,
        managed: Vec<Uuid>,
    ) -> i64 {
        let mut removed = 0;
        for job in legacy {
            if shutdown.is_cancelled() {
                return removed;
            }
            match self.process_legacy(pool, Some(job)).await {
                Ok(LegacyCleanup::Removed) => removed += 1,
                Err(_) => tracing::warn!(%job, "Memory legacy cleanup left for replay"),
                _ => {}
            }
        }
        for job in managed {
            if shutdown.is_cancelled() {
                return removed;
            }
            match process_managed_cleanup(pool, &self.managed, Some(job)).await {
                Ok(ManagedCleanup::Removed) => removed += 1,
                Err(_) => tracing::warn!(%job, "Memory managed cleanup left for replay"),
                _ => {}
            }
        }
        removed
    }

    pub(crate) async fn serve(self, pool: PgPool, shutdown: CancellationToken) {
        let mut clock = crate::app::signals::MEMORY_CLEANUP.clock(Duration::from_secs(2));
        loop {
            tokio::select! {
                biased;
                _ = shutdown.cancelled() => return,
                _ = clock.tick() => {}
            }
            match super::cleanup_journal::next_delay(&pool).await {
                Ok(Some(delay)) if delay.is_zero() => clock.retry(),
                Ok(next) => {
                    clock.scanned(false);
                    if let Some(delay) = next {
                        clock.after(delay);
                    }
                    continue;
                }
                Err(error) => {
                    tracing::warn!(%error, "Memory cleanup queue unavailable");
                    clock.retry();
                    continue;
                }
            }
            for _ in 0..16 {
                if shutdown.is_cancelled() {
                    return;
                }
                let legacy = self.process_legacy(&pool, None).await;
                if shutdown.is_cancelled() {
                    return;
                }
                let managed = process_managed_cleanup(&pool, &self.managed, None).await;
                if legacy.is_err() || managed.is_err() {
                    tracing::warn!(
                        legacy_error = legacy.is_err(),
                        managed_error = managed.is_err(),
                        "Memory cleanup will retry"
                    );
                    break;
                }
                if matches!(legacy, Ok(LegacyCleanup::Idle))
                    && matches!(managed, Ok(ManagedCleanup::Idle))
                {
                    break;
                }
            }
        }
    }
}

async fn bind_legacy(pool: &PgPool, path: PathBuf) -> Result<Uuid, &'static str> {
    const DATABASE: &str = "Legacy Memory volume registry unavailable";
    let mut tx = pool.begin().await.map_err(|_| DATABASE)?;
    sqlx::query("SELECT pg_advisory_xact_lock(38173,0)")
        .execute(&mut *tx).await.map_err(|_| DATABASE)?;
    let expected: Option<Uuid> = sqlx::query_scalar("SELECT id FROM public.file_stores WHERE code='memory-legacy'")
        .fetch_optional(&mut *tx).await.map_err(|_| DATABASE)?;
    let evidence: Vec<Uuid> = if expected.is_some() {
        Vec::new()
    } else {
        sqlx::query_scalar(include_str!("cleanup_journal/legacy_root_evidence.sql"))
            .fetch_all(&mut *tx).await.map_err(|_| DATABASE)?
    };
    let id = tokio::task::spawn_blocking(move || bind_writable_legacy_root(&path, expected, &evidence))
        .await
        .map_err(|_| "Legacy Memory mount check interrupted")?
        .map_err(|_| "Legacy Memory must be the writable volume registered for this database")?;
    if expected.is_none() {
        sqlx::query("INSERT INTO public.file_stores(id,code) VALUES($1,'memory-legacy')")
            .bind(id).execute(&mut *tx).await.map_err(|_| DATABASE)?;
    }
    tx.commit().await.map_err(|_| DATABASE)?;
    Ok(id)
}
