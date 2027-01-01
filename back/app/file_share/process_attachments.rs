//! File metadata and storage locks for previously authorized Process runs.
use crate::app::process::capabilities::{CapabilityError, files::*};
use crate::core::storage;
use serde_json::{Value, json};
use sqlx::{PgConnection, Postgres, Transaction};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

pub(super) fn subscribe() {
    STORED.subscribe(|(db, run, viewer, file, edit)| Box::pin(stored(db, run, viewer, file, edit)))
        .expect("unique stored attachment responder");
    MANIFEST.subscribe(|(db, run, viewer)| Box::pin(manifest(db, run, viewer)))
        .expect("unique file manifest responder");
    SELECT.subscribe(|(tx, agent, run, files, offset, limit, launchers)| {
        Box::pin(selected(tx, agent, run, files, offset, limit, launchers))
    }).expect("unique attachment page responder");
    DIGESTS.subscribe(|(db, run, refs)| Box::pin(digests(db, run, refs)))
        .expect("unique attachment digest responder");
}

/// Apply only after authorizing the exact run. Administrative and delegated
/// reads depend on the current session, not a persistent file grant.
fn file_scope() -> &'static str {
    "WITH principals AS (
        SELECT id FROM public.agents WHERE deleted_at IS NULL AND
            (($4::integer IS NOT NULL AND id=$4) OR ($4 IS NULL AND (user_id=$2 OR $3)))
    ), readable_files AS (
        SELECT l.id FROM public.process_run_files l JOIN public.process_runs r ON r.id=l.run_id

        WHERE l.run_id=$1 AND l.deleted_at IS NULL AND r.deleted_at IS NULL AND (
            l.file_id IS NULL OR l.uri IS DISTINCT FROM 'galaris://processes/runs/'||r.id||'/attachments/'||l.file_id
            OR ($4 IS NULL AND $5)
            OR ($4 IS NOT NULL AND ($6::integer[] IS NULL OR r.launcher_agent_id=ANY($6)))
            OR EXISTS (SELECT FROM public.file_context_access rights
                WHERE rights.file_id=l.file_id AND rights.in_process
                  AND (rights.agent_id IN (SELECT id FROM principals)
                       OR ($4 IS NULL AND rights.user_id=$2))))
    )"
}


async fn stored(
    db: &mut PgConnection, run: Uuid, viewer: Viewer, file: Uuid, edit: bool,
) -> Result<Option<Stored>, sqlx::Error> {
    let Viewer { user, global, agent, admin, launchers } = viewer;
    let lock = if edit { "FOR NO KEY UPDATE OF f" } else { "FOR SHARE OF f" };
    let scope = file_scope();
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "{scope} SELECT f.id,f.name,f.media_type,f.size_bytes,f.sha256
         FROM public.process_run_files link JOIN public.files f ON f.id=link.file_id
         WHERE link.id IN (SELECT id FROM readable_files) AND f.id=$7 AND link.uri COLLATE \"C\"=$8
           AND link.deleted_at IS NULL AND f.deleted_at IS NULL AND f.purged_at IS NULL
           AND f.backend='disk' AND f.storage_key=$9
         FOR SHARE OF link {lock}"
    )))
    .bind(run)
    .bind(user).bind(global).bind(agent).bind(admin).bind(launchers)
    .bind(file)
    .bind(format!("galaris://processes/runs/{run}/attachments/{file}"))
    .bind(storage::file_key(file))
    .fetch_optional(db)
    .await
}

async fn manifest(db: &mut PgConnection, run: Uuid, viewer: Viewer) -> Result<Value, sqlx::Error> {
    let Viewer { user, global, agent, admin, launchers } = viewer;
    let scope = file_scope();
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "{scope} SELECT coalesce(jsonb_agg(jsonb_strip_nulls(jsonb_build_object(
            'uri', link.uri, 'description', link.description,
            'filename', coalesce(stored.name, link.name), 'origin_uri', link.origin_uri,
            'content_type', stored.media_type, 'size', stored.size_bytes, 'sha256', stored.sha256
         )) ORDER BY link.position, link.created_at, link.id), '[]'::jsonb)
         FROM public.process_run_files link
         LEFT JOIN public.files stored ON stored.id=link.file_id AND stored.deleted_at IS NULL
         WHERE link.id IN (SELECT id FROM readable_files)",
    )))
    .bind(run).bind(user).bind(global).bind(agent).bind(admin).bind(launchers)
    .fetch_one(db)
    .await
}

async fn selected(
    tx: &mut Transaction<'_, Postgres>, agent: i32, run: Uuid, files: Option<&[Uuid]>,
    offset: i64, limit: i64, launchers: Option<Vec<i32>>,
) -> Result<Vec<Attachment>, CapabilityError> {
    let rows=sqlx::query_as::<_,Attachment>(
        r#"SELECT f.id,l.uri,f.name,f.media_type,f.size_bytes AS size,f.sha256 AS checksum,f.storage_key
           FROM public.process_run_files l JOIN public.files f ON f.id=l.file_id
           JOIN public.process_runs r ON r.id=l.run_id

           WHERE l.run_id=$1 AND ($2::uuid[] IS NULL OR f.id=ANY($2))
             AND (($6::integer[] IS NULL OR r.launcher_agent_id=ANY($6)) OR EXISTS (SELECT FROM public.file_agent_access rights
                  WHERE rights.file_id=f.id AND rights.agent_id=$5 AND rights.in_process))
             AND l.uri COLLATE "C"='galaris://processes/runs/'||l.run_id::text||'/attachments/'||f.id::text
             AND l.deleted_at IS NULL AND f.deleted_at IS NULL AND f.purged_at IS NULL
             AND f.backend='disk'
           ORDER BY l.position,l.created_at,l.id LIMIT $3 OFFSET $4 FOR SHARE OF l,f"#)
        .bind(run).bind(files).bind(limit).bind(offset).bind(agent).bind(launchers)
        .fetch_all(&mut **tx).await.map_err(|_|CapabilityError::Storage)?;
    if rows
        .iter()
        .any(|row| row.storage_key != storage::file_key(row.id))
    {
        return Err(CapabilityError::Forbidden);
    }
    Ok(rows)
}


async fn digests(
    db: &mut sqlx::PgConnection,
    run: Uuid,
    uris: &BTreeSet<String>,
) -> Result<BTreeMap<String, Value>, sqlx::Error> {
    if uris.is_empty() {
        return Ok(BTreeMap::new());
    }
    // A scalar equality lets PostgreSQL use the exact (run_id,uri) key
    // even with a generic prepared plan. Batch distinct references once.
    let predicate = if uris.len() == 1 {
        "($2::text[])[1]"
    } else {
        "ANY($2)"
    };
    let sql = format!(
        "SELECT l.uri,f.media_type,f.sha256 FROM public.process_run_files l JOIN public.files f ON f.id=l.file_id
          WHERE l.run_id=$1 AND l.uri={predicate} AND l.deleted_at IS NULL AND f.deleted_at IS NULL AND f.purged_at IS NULL
          AND l.uri='galaris://processes/runs/'||l.run_id::text||'/attachments/'||f.id::text
          AND f.backend='disk' AND f.storage_key=left(f.id::text,2)||'/'||substr(f.id::text,3,2)||'/'||f.id::text
          FOR SHARE OF l,f");
    let rows = sqlx::query_as::<_, (String, String, String)>(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(run)
        .bind(uris.iter().collect::<Vec<_>>())
        .fetch_all(db)
        .await?;
    Ok(rows
        .into_iter()
        .map(|(uri, media, digest)| (uri, json!({"media_type":media,"checksum":digest})))
        .collect())
}
