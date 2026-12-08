//! Preservation references outside live Memory's ownership.

use sqlx::PgConnection;
use uuid::Uuid;

#[cfg(target_os = "linux")]
pub(crate) fn protect_storage_orphan(
    db: &mut PgConnection,
    id: Uuid,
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
        Ok(reserved || archive_retains(db, id, true).await?)
    })
}

const ARCHIVES: &[&str] = &[
    "galaris_migration.document_independence_rows",
    "galaris_migration.document_summary_history_sources",
    "galaris_migration.memory_document_split_rows",
    "galaris_migration.memory_text_contents",
];

/// A separate archive can retain the original UUID even after the owning
/// Memory row is erased. For legacy unlink, hold its existing tables stable.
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
