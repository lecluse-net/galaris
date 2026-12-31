//! Revision snapshots and durable indexing intents shared by Memory writers.

pub(super) mod sources;

use serde_json::json;
use sha2::{Digest, Sha256};
use sqlx::PgConnection;
use uuid::Uuid;

pub(super) const INDEX_VERSION: u8 = 6;

pub(super) fn digest(value: &str) -> String {
    hex::encode(Sha256::digest(value.as_bytes()))
}

pub(crate) fn fingerprint(
    content_hash: &str,
    title: &str,
    keywords: &[String],
    content_type: &str,
    media_type: &str,
    summary_hash: &str,
) -> String {
    // Same compact, sorted UTF-8 byte sequence as semantic_fingerprint_values.
    digest(
        &json!({
            "content_hash": content_hash,
            "content_type": content_type,
            "keywords": keywords.iter().map(|value| strip(value)).collect::<Vec<_>>(),
            "media_type": media_type,
            "summary_hash": summary_hash,
            "title": strip(title),
            "version": INDEX_VERSION,
        })
        .to_string(),
    )
}

pub(super) fn strip(text: &str) -> &str {
    text.trim_matches(|ch: char| ch.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&ch))
}

/// Caller owns admission and the transaction locking or inserting the item.
pub(super) async fn snapshot_revision(
    db: &mut PgConnection,
    item: Uuid,
    author_agent_id: Option<i32>,
) -> Result<(), sqlx::Error> {
    snapshot_revisions(db, &[item], author_agent_id).await
}

pub(super) async fn snapshot_revisions(
    db: &mut PgConnection,
    items: &[Uuid],
    author_agent_id: Option<i32>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO public.memory_revisions
           (id,item_id,revision,provider_code,resource_id,content,content_hash,content_type,
            media_type,content_profile_version,filename,title,keywords,metadata,temporal,author_agent_id)
         SELECT gen_random_uuid(),id,revision,provider_code,resource_id,content,content_hash,content_type,
                media_type,content_profile_version,metadata->>'memory_filename',title,keywords,metadata,temporal,$2
         FROM public.memory_items WHERE id=ANY($1)",
    )
    .bind(items)
    .bind(author_agent_id)
    .execute(db)
    .await?;
    Ok(())
}

/// Stage the existing asynchronous contract without requiring an active model.
pub(crate) async fn stage_index(
    db: &mut PgConnection,
    item: Uuid,
    fingerprint: &str,
) -> Result<(), sqlx::Error> {
    stage_indexes(db, &[(item, fingerprint)]).await
}

/// One durable intent per item, one committed wakeup per batch.
pub(super) async fn stage_indexes(
    db: &mut PgConnection,
    entries: &[(Uuid, impl AsRef<str>)],
) -> Result<(), sqlx::Error> {
    if entries.is_empty() {
        return Ok(());
    }
    let (items, hashes): (Vec<_>, Vec<_>) = entries.iter()
        .map(|(item, hash)| (*item, hash.as_ref()))
        .unzip();
    sqlx::query(
        "WITH jobs AS MATERIALIZED (
             SELECT gen_random_uuid() AS id, item, fingerprint
             FROM unnest($1::uuid[],$2::text[]) AS targets(item,fingerprint)
         )
         INSERT INTO public.memory_automation_jobs (id,kind,idempotency_key,payload)
         SELECT id,'semantic_index',
                encode(sha256(convert_to('semantic_index:'||item::text||':'||fingerprint||':'||id::text,'UTF8')), 'hex'),
                jsonb_build_object('item_id',item,'source_fingerprint',fingerprint)
         FROM jobs",
    )
    .bind(items)
    .bind(hashes)
    .execute(&mut *db)
    .await?;
    crate::core::websocket::notify(db, "memory.index", None, serde_json::Value::Null).await
}

/// One stable receipt key per target while Dream retries the oldest request.
pub(crate) const DUE_DOCUMENT_PROJECTIONS: &str = "
    SELECT DISTINCT ON (payload->>'identity', payload->'folder')
           id AS job, available_at, (payload->>'identity')::uuid AS identity,
           CASE WHEN payload->'folder'='true'::jsonb THEN 'folder' ELSE 'document' END AS kind
    FROM public.memory_automation_jobs
    WHERE kind='document_projection' AND status='pending' AND available_at<=statement_timestamp()
      AND pg_input_is_valid(payload->>'identity','uuid')
      AND jsonb_typeof(payload->'folder')='boolean'
    ORDER BY payload->>'identity', payload->'folder', available_at, created_at, id";

/// Run before reading the source, inside the transaction that publishes its links.
/// A later enqueue must survive even if it commits before reconciliation finishes.
pub(crate) async fn consume_document_projections(
    db: &mut PgConnection,
    identity: Uuid,
    folder: bool,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE public.memory_automation_jobs
         SET status='success', attempts=attempts+1, locked_at=NULL, last_error=NULL,
             updated_at=clock_timestamp()
         WHERE kind='document_projection' AND status='pending' AND available_at<=statement_timestamp()
           AND payload @> jsonb_build_object('identity',$1::uuid,'folder',$2::boolean)",
    )
    .bind(identity)
    .bind(folder)
    .execute(db)
    .await?;
    Ok(())
}

async fn wake_dream(db: &mut PgConnection) -> Result<(), sqlx::Error> {
    crate::core::websocket::notify(db, crate::app::signals::DREAM_WAKE, None, json!(null)).await
}

/// Committed Document observers. Each of the index and update
/// lifecycle actions refreshes the Document structure. Goal updates use
/// their own source refresh contract.
pub(crate) async fn enqueue_document_projections(
    pool: &sqlx::PgPool,
    documents: &[Uuid],
    goals: &[Uuid],
) -> Result<(), sqlx::Error> {
    if documents.is_empty() && goals.is_empty() {
        return Ok(());
    }
    let mut tx = pool.begin().await?;
    if !documents.is_empty() {
        sqlx::query(
            "INSERT INTO public.memory_automation_jobs(id,kind,idempotency_key,payload)
         SELECT gen_random_uuid(), 'document_projection',
                'document_projection:' || document::text || ':' || gen_random_uuid()::text,
                jsonb_build_object('identity',document,'folder',false)
         FROM unnest($1::uuid[]) AS docs(document)
         CROSS JOIN (VALUES ('index'), ('update')) AS events(action)",
        )
        .bind(documents)
        .execute(&mut *tx)
        .await?;
        wake_dream(&mut tx).await?;
    }
    stage_goal_projections(&mut tx, goals).await?;
    tx.commit().await
}

/// Stage the refresh in the transaction that changed the Goal or its cycle.
pub(crate) async fn stage_goal_projections(
    db: &mut PgConnection,
    goals: &[Uuid],
) -> Result<(), sqlx::Error> {
    if goals.is_empty() {
        return Ok(());
    }
    sqlx::query(
        "INSERT INTO public.memory_automation_jobs(id,kind,idempotency_key,payload)
         SELECT gen_random_uuid(), 'source_projection',
                encode(sha256(convert_to('source_projection:goal:' || goal::text || ':upsert:'
                       || gen_random_uuid()::text,'UTF8')), 'hex'),
                jsonb_build_object('source_kind','goal','source_id',goal,'action','upsert')
         FROM unnest($1::uuid[]) AS sources(goal)",
    )
    .bind(goals)
    .execute(&mut *db)
    .await?;
    crate::core::websocket::notify(db, "memory.source", None, serde_json::Value::Null).await
}

/// Schedule one structural refresh on document creation or sharing changes.
pub(crate) async fn enqueue_document_projection(
    pool: &sqlx::PgPool,
    document: Uuid,
) -> Result<(), sqlx::Error> {
    let nonce = Uuid::new_v4();
    let mut tx = pool.begin().await?;
    sqlx::query(
        "INSERT INTO public.memory_automation_jobs (id,kind,idempotency_key,payload)
         VALUES($1,'document_projection',$2,$3)",
    )
    .bind(nonce)
    .bind(format!("document_projection:{document}:{nonce}"))
    .bind(json!({"identity":document,"folder":false}))
    .execute(&mut *tx)
    .await?;
    wake_dream(&mut tx).await?;
    tx.commit().await
}

/// A personal placement change requires one structure refresh per affected
/// source. It changes no document revision and does not advance tracking Goals.
pub(crate) async fn stage_document_structure(
    db: &mut PgConnection,
    documents: &[Uuid],
    folders: &[Uuid],
) -> Result<(), sqlx::Error> {
    if documents.is_empty() && folders.is_empty() {
        return Ok(());
    }
    sqlx::query(
        "INSERT INTO public.memory_automation_jobs(id,kind,idempotency_key,payload)
         SELECT gen_random_uuid(), 'document_projection',
                'document_projection:' || source.id::text || ':' || gen_random_uuid()::text,
                jsonb_build_object('identity',source.id,'folder',source.folder)
           FROM (SELECT unnest($1::uuid[]) AS id,false AS folder
                 UNION SELECT unnest($2::uuid[]),true) source",
    )
    .bind(documents)
    .bind(folders)
    .execute(&mut *db)
    .await?;
    wake_dream(db).await
}

/// Publish refresh intents in the same transaction as the profile change.
pub(crate) async fn stage_agent_profiles(
    db: &mut PgConnection,
    agents: &[i32],
) -> Result<(), sqlx::Error> {
    stage_profile_changes(db, agents, "upsert").await
}

pub(crate) async fn stage_agent_archive(
    db: &mut PgConnection,
    agent: i32,
) -> Result<(), sqlx::Error> {
    stage_profile_changes(db, &[agent], "delete").await
}

async fn stage_profile_changes(
    db: &mut PgConnection,
    agents: &[i32],
    action: &str,
) -> Result<(), sqlx::Error> {
    if agents.is_empty() {
        return Ok(());
    }
    sqlx::query(
        "INSERT INTO public.memory_automation_jobs(id,kind,idempotency_key,payload)
         SELECT gen_random_uuid(), 'source_projection',
                encode(sha256(convert_to('source_projection:agent:' || agent::text || ':' || $2::text || ':'
                       || gen_random_uuid()::text, 'UTF8')), 'hex'),
                jsonb_build_object('source_kind','agent','source_id',agent::text,'action',$2::text)
         FROM unnest($1::int[]) AS sources(agent)",
    )
    .bind(agents)
    .bind(action)
    .execute(&mut *db)
    .await?;
    crate::core::websocket::notify(db, "memory.source", None, serde_json::Value::Null).await?;
    super::realtime::invalidate_agents(db, agents.iter().copied()).await
}
