//! Committed cleanup intents for Memory's former native UUID store only.

use sqlx::PgConnection;
use uuid::Uuid;

use super::cleanup_journal::{self, LEGACY};

pub(super) fn canonical_ref(text: &str) -> Option<Uuid> {
    let id = Uuid::parse_str(text).ok()?;
    (id.to_string() == text).then_some(id)
}

/// Never submit a generic Python resource_cleanup job: its scope and replay
/// contract are different. The owned locator must already have been inventoried
/// in the transaction removing the current and historical Memory rows.
pub(super) async fn enqueue(db: &mut PgConnection, ids: &[Uuid]) -> Result<Vec<Uuid>, sqlx::Error> {
    cleanup_journal::enqueue(db, LEGACY, ids).await
}

#[cfg(target_os = "linux")]
mod worker {
    use std::path::Path;

    use sqlx::PgPool;

    use super::*;
    use crate::app::memory::storage_retention::archive_retains;
    use crate::core::storage::unlink_legacy_uuid;

    #[derive(Debug, PartialEq, Eq)]
    pub(crate) enum LegacyCleanup {
        Idle,
        Removed,
        Absent,
        Retained,
        Deferred,
        Invalid,
    }

    /// Process at most one committed native intent. The trusted root must
    /// refer to the old single-shard store, never the shared files volume.
    /// `job` limits a post-commit caller to its receipt; `None` resumes work.
    pub(crate) async fn process_legacy_cleanup(
        pool: &PgPool,
        legacy_root: &Path,
        job: Option<Uuid>,
    ) -> Result<LegacyCleanup, sqlx::Error> {
        let mut tx = pool.begin().await?;
        let Some(selected) = cleanup_journal::claim(&mut *tx, LEGACY, job).await? else {
            return Ok(LegacyCleanup::Idle);
        };
        if selected.locked_at.is_none() {
            tx.commit().await?;
            return Ok(LegacyCleanup::Deferred);
        }
        let id = selected.resource_ref;
        let outcome = if protected(&mut tx, id).await? {
            LegacyCleanup::Retained
        } else {
            let path = legacy_root.to_owned();
            // Move the transaction into blocking I/O too. A cancelled
            // caller may detach it, but cannot release the owner locks
            // before the unlink and directory sync finish.
            let (removed, transaction) =
                tokio::task::spawn_blocking(move || (unlink_legacy_uuid(&path, id), tx))
                    .await
                    .map_err(|_| sqlx::Error::Protocol("Legacy cleanup task failed".to_owned()))?;
            tx = transaction;
            match removed {
                Ok(true) => LegacyCleanup::Removed,
                Ok(false) => LegacyCleanup::Absent,
                Err(_) => LegacyCleanup::Deferred,
            }
        };
        let (evidence, error) = match outcome {
            LegacyCleanup::Removed => ("removed", None),
            LegacyCleanup::Absent => ("absent", None),
            LegacyCleanup::Retained => ("retained", None),
            LegacyCleanup::Deferred => ("deferred", Some("Legacy storage unavailable")),
            LegacyCleanup::Invalid | LegacyCleanup::Idle => unreachable!(),
        };
        // A crash after unlink but before commit leaves a pending job.
        // The next pass verifies absence and syncs the same directory.
        cleanup_journal::acknowledge(&mut *tx, selected, evidence, error).await?;
        tx.commit().await?;
        Ok(outcome)
    }

    async fn protected(db: &mut PgConnection, id: Uuid) -> Result<bool, sqlx::Error> {
        // One legacy unlink per transaction, with no waiting on application
        // writers. Freeze live reference creation until the unlink is durable.
        sqlx::query(
            "LOCK TABLE public.document_attachments,public.document_revisions,public.documents,public.files,
                public.memory_items,public.memory_revisions IN SHARE MODE NOWAIT",
        )
        .execute(&mut *db)
        .await?;
        sqlx::query("SET LOCAL row_security=off")
            .execute(&mut *db)
            .await?;
        let pointer = id.to_string();
        let live: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM public.memory_items WHERE provider_code='native' AND resource_id=$1)
              OR EXISTS(SELECT FROM public.memory_revisions WHERE provider_code='native' AND resource_id=$1)
              OR EXISTS(SELECT FROM public.document_revisions WHERE provider_code='native' AND resource_id=$1)
              OR EXISTS(SELECT FROM public.documents WHERE
                    (provider_code='native' AND resource_id=$1)
                    OR (summary_provider_code='native' AND summary_resource_id=$1))
              OR EXISTS(SELECT FROM public.document_attachments WHERE id=$2)
              OR EXISTS(SELECT FROM (
                      SELECT metadata FROM public.memory_items
                      UNION ALL SELECT metadata FROM public.memory_revisions
                      UNION ALL SELECT metadata FROM public.documents
                      UNION ALL SELECT metadata FROM public.document_revisions
                    ) manifest WHERE
                    manifest.metadata->'document_attachments' @> jsonb_build_array(jsonb_build_object('id',$1::text))
                    OR manifest.metadata->'retained_document_attachments' @> jsonb_build_array(jsonb_build_object('id',$1::text)))
              OR EXISTS(SELECT FROM public.files WHERE id=$2)",
        )
        .bind(&pointer)
        .bind(id)
        .fetch_one(&mut *db)
        .await?;
        Ok(live || archive_retains(db, id, true).await?)
    }
}

#[cfg(target_os = "linux")]
pub(crate) use worker::{LegacyCleanup, process_legacy_cleanup};
