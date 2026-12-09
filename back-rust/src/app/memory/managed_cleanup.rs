//! Classify Memory payloads and manifests. Only Storage purges managed bytes.

use std::collections::{BTreeMap, BTreeSet};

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

pub(super) struct Files {
    pub(super) legacy: Vec<Uuid>,
    pub(super) managed: Vec<Uuid>,
}

/// Validate historical manifests without treating them as ownership. A
/// registered body locator must match the immutable hash of its payload.
pub(super) async fn inventory(
    db: &mut PgConnection,
    contact: Uuid,
    items: &[Uuid],
    pointers: Vec<(Uuid, Option<String>)>,
) -> Result<Option<Files>, sqlx::Error> {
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
    let mut bodies = BTreeMap::<Uuid, Vec<String>>::new();
    for (id, hash) in pointers {
        bodies.entry(id).or_default().extend(hash);
    }
    let ids: Vec<_> = all_manifest.iter().copied().chain(bodies.keys().copied()).collect();
    let registered: Vec<(Uuid, bool, String)> = sqlx::query_as(
        "SELECT id,deleted_at IS NOT NULL AND purged_at IS NULL,sha256
         FROM public.files WHERE id=ANY($1) ORDER BY id FOR SHARE",
    )
    .bind(&ids)
    .fetch_all(&mut *db)
    .await?;
    let mut managed = Vec::new();
    for (id, pending_purge, sha256) in registered {
        all_manifest.remove(&id);
        let hashes = bodies.remove(&id).unwrap_or_default();
        if hashes.iter().any(|hash| hash != &sha256) {
            return Ok(None);
        }
        if pending_purge
            && (!hashes.is_empty() || live_manifest.contains(&id))
            && !archive_retains(db, id, false).await?
        {
            managed.push(id);
        }
    }
    Ok(all_manifest.is_empty().then(|| Files {
        legacy: bodies.into_keys().collect(),
        managed,
    }))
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
    use crate::core::storage::{PurgeError, PurgeOutcome, purge_orphaned_file};

    #[derive(Debug, PartialEq, Eq)]
    pub(crate) enum ManagedCleanup {
        Idle,
        Removed,
        Absent,
        Retained,
        Deferred,
        Invalid,
    }

    fn protect_payload(
        db: &mut PgConnection,
        file: Uuid,
    ) -> futures_util::future::BoxFuture<'_, Result<bool, sqlx::Error>> {
        Box::pin(super::super::storage_retention::payload_retained(db, file))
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
        // Inspect and fence the archive inside Storage's transaction so a
        // concurrent archive write cannot slip between the check and unlink.
        let outcome = match purge_orphaned_file(pool, root, file, protect_payload).await {
            Ok(Some(PurgeOutcome::Removed)) => ManagedCleanup::Removed,
            Ok(Some(PurgeOutcome::AlreadyAbsent | PurgeOutcome::AlreadyPurged)) => {
                ManagedCleanup::Absent
            }
            Ok(None | Some(PurgeOutcome::NotRetired)) | Err(PurgeError::Referenced) => {
                ManagedCleanup::Retained
            }
            Err(_) => ManagedCleanup::Deferred,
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
        let job = claimed.id;
        if let Err(acknowledgement) = cleanup_journal::acknowledge(pool, claimed, evidence, error).await {
            if outcome != ManagedCleanup::Removed {
                return Err(acknowledgement);
            }
            // Storage already committed the removal. Report that confirmed
            // effect even if the journal needs to recover the expired lease.
            tracing::warn!(%job, "Managed removal committed but cleanup acknowledgement failed");
        }
        Ok(outcome)
    }
}

#[cfg(target_os = "linux")]
pub(crate) use worker::{ManagedCleanup, process_managed_cleanup};
