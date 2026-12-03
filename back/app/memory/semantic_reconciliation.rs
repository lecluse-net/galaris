//! Converge durable index intentions. The Memory worker still owns inference.

use galaris_database::{Connection, Postgres, Row, Settings, Transaction, query};
use galaris_dbadmin::{
    native_action::sql_diagnostic,
    native_data::{Catalogue, ReconcileContext, ReconcileEvent},
};
use serde_json::json;
use sha2::{Digest, Sha256};

const KEY: &str = "app.memory.semantic_index";
const VERSION: i32 = 6;

/// Record the existing worker's cheap rebuild intent in the caller's write
/// transaction. Queueing it does not resolve or contact an embedding provider.
pub async fn enqueue_embedding_reconciliation(
    db: &mut galaris_database::PgConnection,
) -> Result<(), galaris_database::Error> {
    query(
        "INSERT INTO public.memory_automation_jobs (id,kind,idempotency_key,payload)
         VALUES (pg_catalog.gen_random_uuid(),'semantic_reconcile',
           encode(sha256(convert_to('semantic_reconcile:' || pg_catalog.gen_random_uuid()::text,
               'UTF8')),'hex'),'{}'::jsonb)",
    ).execute(db).await?;
    Ok(())
}

const PAGE: &str = "
    SELECT m.id::text, coalesce(d.content_hash,m.content_hash) AS content_hash,
           coalesce(d.title,m.title) AS title, m.keywords::text,
           coalesce(d.content_type,m.content_type) AS content_type, coalesce(d.media_type,m.media_type) AS media_type,
           m.semantic_fingerprint, coalesce(d.summary_content_hash, '') AS summary_hash,
           EXISTS(SELECT 1 FROM public.memory_embedding_manifests p
              WHERE p.item_id=m.id AND p.model_key=$2 AND p.source_fingerprint=m.semantic_fingerprint
                AND p.index_version=$3 AND p.chunk_count=(
                    SELECT count(*) FROM public.memory_embedding_chunks c
                    WHERE c.item_id=p.item_id AND c.model_key=p.model_key
                      AND c.source_fingerprint=p.source_fingerprint AND c.dimensions=p.dimensions
                      AND public.vector_dims(c.embedding)=p.dimensions
                      AND (c.embedding OPERATOR(public.<#>) c.embedding)::double precision < 0
                      AND c.chunk_index>=0 AND c.chunk_index<p.chunk_count
                )) AS ready
      FROM public.memory_items m
      LEFT JOIN public.documents d ON d.id=m.id AND m.node_kind='document' AND d.deleted_at IS NULL
     WHERE m.deleted_at IS NULL AND coalesce(d.document_format,'text') NOT IN ('data','dataset','process')
       AND (m.node_kind NOT IN ('attachment','folder') OR m.search_text <> '')
       AND ($1::text IS NULL OR m.id > $1::text::uuid)
     ORDER BY m.id LIMIT 250 FOR NO KEY UPDATE OF m";

const FINGERPRINTS: &str = "
    UPDATE public.memory_items m SET semantic_fingerprint=p.fingerprint
      FROM unnest($1::text[], $2::text[]) p(id,fingerprint)
     WHERE m.id=p.id::uuid AND m.semantic_fingerprint IS DISTINCT FROM p.fingerprint";

const JOBS: &str = "
    INSERT INTO public.memory_automation_jobs AS existing (id,kind,idempotency_key,payload)
    SELECT pg_catalog.gen_random_uuid(),'semantic_index',p.job_key,
           jsonb_build_object('item_id',p.id,'source_fingerprint',p.fingerprint,'model_key',$4::text,'force',false)
      FROM unnest($1::text[], $2::text[], $3::text[]) p(id,fingerprint,job_key)
    ON CONFLICT(idempotency_key) DO UPDATE SET
      status='pending', attempts=0, available_at=pg_catalog.clock_timestamp(),
      locked_at=NULL, last_error=NULL, payload=excluded.payload
    WHERE existing.status='success'";

fn strip(value: &str) -> &str {
    value.trim_matches(|ch: char| ch.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&ch))
}

fn sha(value: &str) -> String {
    format!("{:x}", Sha256::digest(value.as_bytes()))
}

pub(super) fn fingerprint(content_hash: &str, title: &str, keywords: &[String], content_type: &str,
    media_type: &str, summary_hash: &str) -> String {
    // Same compact, sorted UTF-8 representation as semantic_fingerprint_values.
    sha(&json!({
        "content_hash": content_hash, "content_type": content_type,
        "keywords": keywords.iter().map(|word| strip(word)).collect::<Vec<_>>(),
        "media_type": media_type, "summary_hash": summary_hash,
        "title": strip(title), "version": VERSION,
    }).to_string())
}

async fn publish_page(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, model: &str, after: Option<&str>,
) -> Result<Option<String>, String> {
    let rows = query(PAGE).bind(after).bind(model).bind(VERSION).fetch_all(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "lock the next Memory semantic reconciliation page", &error))?;
    let Some(last) = rows.last() else { return Ok(None) };
    let mut changed = Vec::new();
    let mut updated = Vec::new();
    let mut items = Vec::new();
    let mut fingerprints = Vec::new();
    let mut keys = Vec::new();
    for row in &rows {
        let id: &str = row.get("id");
        let keywords: Vec<String> = serde_json::from_str(row.get("keywords"))
            .map_err(|_| "Invalid Memory keywords for the semantic index")?;
        let digest = fingerprint(row.get("content_hash"), row.get("title"), &keywords,
                                 row.get("content_type"), row.get("media_type"), row.get("summary_hash"));
        let previous: &str = row.get("semantic_fingerprint");
        if digest != previous {
            changed.push(id);
            updated.push(digest.clone());
        } else if row.get::<bool, _>("ready") {
            continue;
        }
        keys.push(sha(&format!("semantic_index:{id}:{digest}:{model}")));
        items.push(id);
        fingerprints.push(digest);
    }
    if !changed.is_empty() {
        query(FINGERPRINTS).bind(&changed).bind(updated).execute(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "store the repaired Memory semantic fingerprints", &error))?;
    }
    if !items.is_empty() {
        query(JOBS).bind(&items).bind(fingerprints).bind(keys).bind(model).execute(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "queue the missing Memory semantic projections", &error))?;
    }
    Ok(Some(last.get("id")))
}

async fn reconcile(context: ReconcileContext<'_>) -> Result<(), String> {
    let database = context.database;
    let mut connection = database.connect_for_write("galaris-dbadmin-memory-semantic-index").await?;
    // Keep this selection for the entire scan, just as the worker understands
    // a job's model identity. A later model change gets its own jobs.
    let Some(model) = galaris_llm::embedding_identity::current_key(&mut connection, database).await? else {
        return Ok(());
    };
    let mut cursor: Option<String> = None;
    loop {
        let mut tx = connection.begin().await
            .map_err(|error| sql_diagnostic(database, "begin one Memory semantic reconciliation page", &error))?;
        let result = publish_page(&mut tx, database, &model, cursor.as_deref()).await;
        let next = match result {
            Ok(next) => {
                tx.commit().await.map_err(|error| {
                    sql_diagnostic(database, "commit one Memory semantic reconciliation page", &error)
                })?;
                next
            }
            Err(primary) => return match tx.rollback().await {
                Ok(()) => Err(primary),
                Err(error) => Err(format!("{primary}\n{}", sql_diagnostic(database, "roll back the Memory semantic reconciliation page", &error))),
            },
        };
        let Some(next) = next else { return Ok(()) };
        cursor = Some(next);
        (context.report)(ReconcileEvent::Progress)?;
    }
}

pub(super) fn register(catalogue: &mut Catalogue) -> Result<(), String> {
    catalogue.register_reconciler(
        "app.memory", KEY,
        &["app.llm.current_profile", "app.memory.source_projections", "app.memory.editorial_text", "app.memory.catalogue_descriptions"],
        false, reconcile,
    )
}

#[cfg(test)]
#[path = "semantic_reconciliation_tests.rs"]
mod tests;
