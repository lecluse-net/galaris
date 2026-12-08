//! Memory selects manifest entries. Only Storage can purge a retired file.

use std::collections::BTreeSet;

use serde_json::Value;
use sqlx::PgConnection;
use uuid::Uuid;

use super::{
    cleanup_journal::{self, MANAGED},
    legacy_cleanup::canonical_ref,
    storage_retention::archive_retains,
};

fn attachments(metadata: &Value) -> Option<BTreeSet<Uuid>> {
    let metadata = metadata.as_object()?;
    let mut ids = BTreeSet::new();
    for field in ["document_attachments", "retained_document_attachments"] {
        if let Some(value) = metadata.get(field) {
            for entry in value.as_array()? {
                ids.insert(canonical_ref(entry.get("id")?.as_str()?)?);
            }
        }
    }
    // Image aliases are not a second ownership source. Accept only images
    // backed by one of the explicit attachment manifest entries in this row.
    if let Some(value) = metadata.get("content_images") {
        for uri in value.as_array()? {
            let (document, file) = uri
                .as_str()?
                .strip_prefix("document://")?
                .split_once("/attachments/")?;
            canonical_ref(document)?;
            if !ids.contains(&canonical_ref(file)?) {
                return None;
            }
        }
    }
    Some(ids)
}

/// Do not invent a FileStore identity for an unregistered legacy pointer.
/// Only current and explicitly retained manifest entries are purge candidates,
/// as in Python. Historical metadata is validated but cannot claim ownership.
pub(super) async fn inventory(
    db: &mut PgConnection,
    contact: Uuid,
    items: &[Uuid],
) -> Result<Option<Vec<Uuid>>, sqlx::Error> {
    let rows: Vec<(bool, Value)> = sqlx::query_as(
        "SELECT true AS current,metadata FROM public.memory_items WHERE id=$1 OR id=ANY($2)
         UNION ALL SELECT false AS current,metadata FROM public.memory_revisions WHERE item_id=$1 OR item_id=ANY($2)",
    )
    .bind(contact)
    .bind(items)
    .fetch_all(&mut *db)
    .await?;
    let mut live_manifest = BTreeSet::new();
    let mut all_manifest = BTreeSet::new();
    for (current, row) in rows {
        let Some(ids) = attachments(&row) else {
            return Ok(None);
        };
        if current {
            live_manifest.extend(ids.iter().copied());
        }
        all_manifest.extend(ids);
    }
    if all_manifest.is_empty() {
        return Ok(Some(Vec::new()));
    }
    let ids: Vec<_> = all_manifest.into_iter().collect();
    let registered: Vec<(Uuid, bool)> = sqlx::query_as(
        "SELECT id,deleted_at IS NOT NULL AND purged_at IS NULL
         FROM public.files WHERE id=ANY($1) ORDER BY id FOR SHARE",
    )
    .bind(&ids)
    .fetch_all(&mut *db)
    .await?;
    if registered.len() != ids.len() {
        return Ok(None);
    }
    let mut eligible = Vec::new();
    for (id, pending_purge) in registered {
        if pending_purge && live_manifest.contains(&id) && !archive_retains(db, id, false).await? {
            eligible.push(id);
        }
    }
    Ok(Some(eligible))
}

pub(super) async fn enqueue(
    db: &mut PgConnection,
    files: &[Uuid],
) -> Result<Vec<Uuid>, sqlx::Error> {
    cleanup_journal::enqueue(db, MANAGED, files).await
}

#[cfg(target_os = "linux")]
mod worker {
    use std::path::Path;

    use sqlx::PgPool;

    use super::*;
    use crate::core::storage::{PurgeError, PurgeOutcome, purge_retired_file};

    #[derive(Debug, PartialEq, Eq)]
    pub(crate) enum ManagedCleanup {
        Idle,
        Removed,
        Absent,
        Retained,
        Deferred,
        Invalid,
    }

    /// Run one committed Memory intent. Do not retain a pool connection
    /// while calling Storage: its purge port owns an independent transaction.
    pub(crate) async fn process_managed_cleanup(
        pool: &PgPool,
        root: &Path,
        job: Option<Uuid>,
    ) -> Result<ManagedCleanup, sqlx::Error> {
        let Some(claimed) = cleanup_journal::claim(pool, MANAGED, job).await? else {
            return Ok(ManagedCleanup::Idle);
        };
        if claimed.locked_at.is_none() {
            return Ok(ManagedCleanup::Deferred);
        }
        let file = claimed.resource_ref;
        let preserved = {
            let mut db = pool.acquire().await?;
            archive_retains(&mut db, file, false).await?
        };
        let outcome = if preserved {
            ManagedCleanup::Retained
        } else {
            match purge_retired_file(pool, root, file).await {
                Ok(PurgeOutcome::Removed) => ManagedCleanup::Removed,
                Ok(PurgeOutcome::AlreadyAbsent | PurgeOutcome::AlreadyPurged) => {
                    ManagedCleanup::Absent
                }
                Ok(PurgeOutcome::NotRetired) | Err(PurgeError::Referenced) => {
                    ManagedCleanup::Retained
                }
                Err(_) => ManagedCleanup::Deferred,
            }
        };
        let (evidence, error) = match outcome {
            ManagedCleanup::Removed => ("removed", None),
            ManagedCleanup::Absent => ("absent", None),
            ManagedCleanup::Retained => ("retained", None),
            ManagedCleanup::Deferred => {
                ("deferred", Some("FileStore purge temporarily unavailable"))
            }
            ManagedCleanup::Invalid | ManagedCleanup::Idle => unreachable!(),
        };
        // A crash between the Storage commit and this acknowledgement is
        // safe: the durable lease expires and Storage observes AlreadyPurged.
        cleanup_journal::acknowledge(pool, claimed, evidence, error).await?;
        Ok(outcome)
    }
}

#[cfg(target_os = "linux")]
pub(crate) use worker::{ManagedCleanup, process_managed_cleanup};
