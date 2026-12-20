//! Preservation references outside live Memory's ownership.

use std::collections::BTreeSet;

use sqlx::PgConnection;
use uuid::Uuid;

#[cfg(target_os = "linux")]
pub(crate) fn protect_storage_orphan(
    db: &mut PgConnection,
    id: Uuid,
) -> futures_util::future::BoxFuture<'_, Result<bool, sqlx::Error>> {
    protect(db, id, false)
}

/// Document deletion keeps an inactive attachment row for history. Only the
/// Document cleanup consumer may treat that tombstone as released.
#[cfg(target_os = "linux")]
pub(crate) fn protect_document_cleanup(
    db: &mut PgConnection,
    id: Uuid,
) -> futures_util::future::BoxFuture<'_, Result<bool, sqlx::Error>> {
    protect(db, id, true)
}

#[cfg(target_os = "linux")]
fn protect(
    db: &mut PgConnection,
    id: Uuid,
    document_cleanup: bool,
) -> futures_util::future::BoxFuture<'_, Result<bool, sqlx::Error>> {
    Box::pin(async move {
        // Core holds the file row exclusively here. Memory takes a shared
        // row lock through commit when it inventories and enqueues.
        let reserved: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM galaris_memory_runtime.storage_cleanup
             WHERE kind=$1 AND resource_ref=$2 AND status IN ('pending','running','abandoned'))",
        )
        .bind(super::cleanup_journal::MANAGED)
        .bind(id)
        .fetch_one(&mut *db)
        .await?;
        Ok(reserved || retained(db, id, document_cleanup).await?)
    })
}

/// Managed purge already holds the file row exclusively, fencing new direct
/// foreign keys. Native UUID strings and manifests do not take that lock.
#[cfg(target_os = "linux")]
pub(super) async fn payload_retained(db: &mut PgConnection, id: Uuid) -> Result<bool, sqlx::Error> {
    retained(db, id, false).await
}

#[cfg(target_os = "linux")]
async fn retained(
    db: &mut PgConnection,
    id: Uuid,
    document_cleanup: bool,
) -> Result<bool, sqlx::Error> {
    sqlx::query(
        "LOCK TABLE public.document_attachments,public.document_revisions,public.documents,
            public.memory_items,public.memory_revisions IN SHARE MODE NOWAIT",
    )
    .execute(&mut *db)
    .await?;
    sqlx::query("SET LOCAL row_security=off")
        .execute(&mut *db)
        .await?;
    let live: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM public.memory_items WHERE provider_code='native' AND resource_id=$1)
          OR EXISTS(SELECT FROM public.memory_revisions WHERE provider_code='native' AND resource_id=$1)
          OR EXISTS(SELECT FROM public.document_revisions WHERE file_id=$2 OR (provider_code='native' AND resource_id=$1))
          OR EXISTS(SELECT FROM public.documents WHERE file_id=$2
                OR (provider_code='native' AND resource_id=$1)
                OR (summary_provider_code='native' AND summary_resource_id=$1))
          OR EXISTS(SELECT FROM public.document_attachments a WHERE a.id=$2
                AND (NOT $3 OR a.active OR a.memory_item_id IS NOT NULL OR NOT EXISTS(
                    SELECT FROM public.documents d WHERE d.id=a.document_id AND d.deleted_at IS NOT NULL)))
          OR EXISTS(SELECT FROM public.dataset_attachments WHERE file_id=$2)
          OR EXISTS(SELECT FROM public.chat_draft_files WHERE file_id=$2)
          OR EXISTS(SELECT FROM public.file_owners WHERE file_id=$2)
          OR EXISTS(SELECT FROM public.process_run_files WHERE file_id=$2)
          OR EXISTS(SELECT FROM (
                  SELECT metadata FROM public.memory_items
                  UNION ALL SELECT metadata FROM public.memory_revisions
                  UNION ALL SELECT metadata FROM public.documents
                  UNION ALL SELECT metadata FROM public.document_revisions
                ) manifest WHERE
                manifest.metadata->'document_attachments' @> jsonb_build_array(jsonb_build_object('id',$1::text))
                OR manifest.metadata->'retained_document_attachments' @> jsonb_build_array(jsonb_build_object('id',$1::text)))",
    )
    .bind(id.to_string())
    .bind(id)
    .bind(document_cleanup)
    .fetch_one(&mut *db)
    .await?;
    Ok(live || !archive_references(db, &[id], true).await?.is_empty())
}

const ARCHIVES: &[&str] = &[
    "galaris_migration.document_independence_rows",
    "galaris_migration.document_summary_history_sources",
    "galaris_migration.typed_document_sources",
    "galaris_migration.memory_document_split_rows",
    "galaris_migration.memory_text_contents",
];

/// A separate archive can retain the original UUID even after the owning
/// Memory row is erased. Hold its existing tables stable during unlink.
pub(super) async fn archive_references(
    db: &mut PgConnection,
    ids: &[Uuid],
    fence: bool,
) -> Result<BTreeSet<Uuid>, sqlx::Error> {
    if ids.is_empty() {
        return Ok(BTreeSet::new());
    }
    // Archives may appear during an upgrade. Discover them once per operation,
    // and interpolate table names only from the fixed, schema-qualified list.
    let present: Vec<bool> = sqlx::query_scalar(
        "SELECT to_regclass(name) IS NOT NULL
         FROM unnest($1::text[]) WITH ORDINALITY AS a(name,ordinal) ORDER BY ordinal",
    )
    .bind(ARCHIVES)
    .fetch_all(&mut *db)
    .await?;
    let archives: Vec<_> = ARCHIVES.iter().copied().zip(present)
        .filter_map(|(name, exists)| exists.then_some(name))
        .collect();
    if archives.is_empty() {
        return Ok(BTreeSet::new());
    }
    if fence {
        sqlx::query(&format!("LOCK TABLE {} IN SHARE MODE NOWAIT", archives.join(",")))
            .execute(&mut *db)
            .await?;
    }
    let checks = archives.into_iter().map(|archive| {
        let references = if archive.ends_with(".memory_text_contents") {
            "resource_ref=p.id::text"
        } else {
            "(snapshot->>'provider_code'='native' AND snapshot->>'resource_id'=p.id::text)
               OR (snapshot->>'memory_provider_code'='native' AND snapshot->>'memory_resource_id'=p.id::text)
               OR (snapshot->>'summary_provider_code'='native' AND snapshot->>'summary_resource_id'=p.id::text)
               OR snapshot->>'file_id'=p.id::text
               OR snapshot->'metadata'->'document_attachments' @> jsonb_build_array(jsonb_build_object('id',p.id::text))
               OR snapshot->'metadata'->'retained_document_attachments' @> jsonb_build_array(jsonb_build_object('id',p.id::text))"
        };
        format!("EXISTS(SELECT FROM {archive} WHERE {references})")
    }).collect::<Vec<_>>().join(" OR ");
    let retained = sqlx::query_scalar::<_, Uuid>(&format!(
        "SELECT p.id FROM unnest($1::uuid[]) AS p(id) WHERE {checks}"
    ))
    .bind(ids)
    .fetch_all(db)
    .await?;
    Ok(retained.into_iter().collect())
}
