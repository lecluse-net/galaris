//! Preservation references outside live Memory's ownership.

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
    Ok(live || archive_retains(db, id, true).await?)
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
pub(super) async fn archive_retains(
    db: &mut PgConnection,
    id: Uuid,
    fence: bool,
) -> Result<bool, sqlx::Error> {
    let pointer = id.to_string();
    for &archive in ARCHIVES {
        let exists: bool = sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL")
            .bind(archive)
            .fetch_one(&mut *db)
            .await?;
        if !exists {
            continue;
        }
        if fence {
            sqlx::query(&format!("LOCK TABLE {archive} IN SHARE MODE NOWAIT"))
                .execute(&mut *db)
                .await?;
        }
        let references = if archive.ends_with(".memory_text_contents") {
            "resource_ref=$1"
        } else {
            "(snapshot->>'provider_code'='native' AND snapshot->>'resource_id'=$1)
               OR (snapshot->>'memory_provider_code'='native' AND snapshot->>'memory_resource_id'=$1)
               OR (snapshot->>'summary_provider_code'='native' AND snapshot->>'summary_resource_id'=$1)
               OR snapshot->>'file_id'=$1
               OR snapshot->'metadata'->'document_attachments' @> jsonb_build_array(jsonb_build_object('id',$1::text))
               OR snapshot->'metadata'->'retained_document_attachments' @> jsonb_build_array(jsonb_build_object('id',$1::text))"
        };
        if sqlx::query_scalar::<_, bool>(&format!(
            "SELECT EXISTS(SELECT FROM {archive} WHERE {references})"
        ))
        .bind(&pointer)
        .fetch_one(&mut *db)
        .await?
        {
            return Ok(true);
        }
    }
    Ok(false)
}
