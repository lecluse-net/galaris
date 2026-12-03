//! Retire only derived Agent, Goal and Goal-cycle memories outside their source lifetime.

use galaris_database::{Acquire, Postgres, Row, Settings, Transaction, query, query_scalar};
use galaris_dbadmin::native_action::sql_diagnostic;
use galaris_dbadmin::native_data::{ReconcileContext, ReconcileEvent};

pub const KEY: &str = "app.memory.source_projection_retention";
const BATCH_SIZE: i64 = 100;
pub(super) const CYCLE_WINDOW: i64 = 100;
const EMPTY_HASH: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

// Keep the window by canonical (sequence, identity), not by which cycles
// happen to have received projections already.
const STALE_CYCLES: &str = r#"
    SELECT c.id::text AS id, c.memory_item_id::text AS memory_item_id
    FROM public.goal_cycles c JOIN public.goals g ON g.id = c.goal_id
    WHERE c.memory_item_id IS NOT NULL AND g.deleted_at IS NULL
      AND ($1::text IS NULL OR c.id > $1::text::uuid)
      AND EXISTS (
          SELECT 1 FROM public.goal_cycles newer
          WHERE newer.goal_id = c.goal_id AND (newer.sequence, newer.id) > (c.sequence, c.id)
          LIMIT 1 OFFSET ($2::bigint - 1)
      )
    ORDER BY c.id LIMIT $3 FOR UPDATE OF c
"#;

const ORPHANS: &str = r#"
    SELECT i.id::text AS id, i.managed_source_kind AS kind, i.managed_source_ref AS source_ref
    FROM public.memory_items i
    WHERE i.deleted_at IS NULL AND i.source_managed AND i.managed_source_ref IS NOT NULL
      AND ($1::text IS NULL OR i.id > $1::text::uuid)
      AND CASE i.managed_source_kind
        WHEN 'agent' THEN NOT EXISTS (
            SELECT 1 FROM public.agents a
            WHERE a.id = CASE WHEN pg_input_is_valid(substring(i.managed_source_ref FROM 7), 'integer')
                         THEN substring(i.managed_source_ref FROM 7)::integer END
              AND i.managed_source_ref = 'agent:' || a.id::text AND a.deleted_at IS NULL
        )
        WHEN 'goal' THEN NOT EXISTS (
            SELECT 1 FROM public.goals g
            WHERE g.id = CASE WHEN pg_input_is_valid(substring(i.managed_source_ref FROM 6), 'uuid')
                         THEN substring(i.managed_source_ref FROM 6)::uuid END
              AND i.managed_source_ref = 'goal:' || g.id::text AND g.deleted_at IS NULL
        )
        WHEN 'goal_cycle' THEN NOT EXISTS (
            SELECT 1 FROM public.goal_cycles c JOIN public.goals g ON g.id = c.goal_id
            WHERE c.id = CASE WHEN pg_input_is_valid(substring(i.managed_source_ref FROM 12), 'uuid')
                         THEN substring(i.managed_source_ref FROM 12)::uuid END
              AND i.managed_source_ref = 'goal-cycle:' || c.id::text AND g.deleted_at IS NULL
              AND NOT EXISTS (
                  SELECT 1 FROM public.goal_cycles newer
                  WHERE newer.goal_id = c.goal_id AND (newer.sequence, newer.id) > (c.sequence, c.id)
                  LIMIT 1 OFFSET ($2::bigint - 1)
              )
        )
        ELSE false
      END
    ORDER BY i.id LIMIT $3 FOR UPDATE OF i
"#;

async fn find_projection(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, kind: &str,
    source_ref: &str, pointer: &str,
) -> Result<Option<String>, String> {
    let row = query(
        "SELECT id, source_managed, managed_source_kind, managed_source_ref
         FROM public.memory_items WHERE id = $1::text::uuid AND deleted_at IS NULL FOR UPDATE",
    )
    .bind(pointer)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|error| sql_diagnostic(database, "lock the pointed Memory projection", &error))?;
    if let Some(row) = row {
        let owned = row.get::<bool, _>("source_managed")
            && row.get::<Option<&str>, _>("managed_source_kind") == Some(kind)
            && row.get::<Option<&str>, _>("managed_source_ref") == Some(source_ref);
        if !owned {
            return Err("The canonical source points to a different or user-managed Memory item".into());
        }
        return Ok(Some(pointer.to_owned()));
    }
    query_scalar(
        "SELECT id::text FROM public.memory_items WHERE source_managed AND deleted_at IS NULL
         AND managed_source_kind = $1 AND managed_source_ref = $2 FOR UPDATE",
    )
    .bind(kind)
    .bind(source_ref)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|error| sql_diagnostic(database, "find the exact Memory projection", &error))
}

async fn retire(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, item: &str, kind: &str,
    source_ref: &str,
) -> Result<(), String> {
    // Keep filesystem I/O out of this transaction. Historical providers and
    // archived bytes belong to the existing deferred cleanup consumer. Record
    // its original idempotency key before erasing the corresponding pointer.
    let scope_matches: bool = query_scalar(
        "SELECT EXISTS(SELECT 1 FROM public.memory_items WHERE id = $1::text::uuid AND deleted_at IS NULL
          AND node_kind = 'memory' AND source_managed AND managed_source_kind = $2
          AND managed_source_ref = $3)",
    )
    .bind(item)
    .bind(kind)
    .bind(source_ref)
    .fetch_one(&mut **tx)
    .await
    .map_err(|error| sql_diagnostic(database, "revalidate Memory projection ownership", &error))?;
    if !scope_matches {
        return Err("The Memory object is not the expected derived projection".into());
    }
    erase_owned_projection(tx, database, item, false).await
}

/// A former catalogue file can lose its final proven location while its source
/// reference remains reserved by the tombstone. The caller has locked and
/// verified exact file ownership before retiring that last location.
pub(super) async fn erase_owned_projection(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, item: &str, retain_catalogue_source: bool,
) -> Result<(), String> {

    query(
        r#"
        WITH pointers AS (
            SELECT provider_code, resource_id, content FROM public.memory_items WHERE id = $1::text::uuid
            UNION ALL
            SELECT provider_code, resource_id, content FROM public.memory_revisions WHERE item_id = $1::text::uuid
            UNION ALL
            SELECT 'native', attachment->>'id', NULL
            FROM public.memory_items i CROSS JOIN LATERAL
                jsonb_array_elements(
                    CASE WHEN jsonb_typeof(i.metadata->'document_attachments') = 'array'
                         THEN i.metadata->'document_attachments' ELSE '[]'::jsonb END
                    || CASE WHEN jsonb_typeof(i.metadata->'retained_document_attachments') = 'array'
                            THEN i.metadata->'retained_document_attachments' ELSE '[]'::jsonb END
                ) AS attachment
            WHERE i.id = $1::text::uuid AND jsonb_typeof(attachment->'id') = 'string'
        ), owned_external AS (
            SELECT provider_code, resource_id FROM pointers
            WHERE resource_id IS NOT NULL AND btrim(resource_id) <> ''
            GROUP BY provider_code, resource_id HAVING bool_and(content IS NULL)
        )
        INSERT INTO public.memory_automation_jobs (id, kind, idempotency_key, payload)
        SELECT gen_random_uuid(), 'resource_cleanup',
               encode(sha256(convert_to('resource_cleanup:' || p.provider_code || ':' || p.resource_id, 'UTF8')), 'hex'),
               jsonb_build_object('provider_code', p.provider_code, 'resource_id', p.resource_id)
        FROM owned_external p
        WHERE NOT EXISTS (
            SELECT 1 FROM public.memory_items i
            WHERE i.id <> $1::text::uuid AND (i.provider_code, i.resource_id) = (p.provider_code, p.resource_id)
        ) AND NOT EXISTS (
            SELECT 1 FROM public.memory_revisions r
            WHERE r.item_id <> $1::text::uuid AND (r.provider_code, r.resource_id) = (p.provider_code, p.resource_id)
        ) AND NOT EXISTS (
            SELECT 1 FROM public.documents d
            WHERE (d.provider_code, d.resource_id) = (p.provider_code, p.resource_id)
               OR (d.summary_provider_code, d.summary_resource_id) = (p.provider_code, p.resource_id)
        ) AND NOT EXISTS (
            SELECT 1 FROM public.document_revisions d
            WHERE (d.provider_code, d.resource_id) = (p.provider_code, p.resource_id)
        )
        ON CONFLICT (idempotency_key) DO NOTHING
        "#,
    )
    .bind(item)
    .execute(&mut **tx)
    .await
    .map_err(|error| sql_diagnostic(database, "stage cleanup of detached Memory resources", &error))?;

    for (sql, stage) in [
        ("DELETE FROM public.memory_embedding_manifests WHERE item_id = $1::text::uuid", "remove Memory embedding manifest"),
        ("DELETE FROM public.memory_embedding_chunks WHERE item_id = $1::text::uuid", "remove Memory embedding chunks"),
        ("DELETE FROM public.memory_revisions WHERE item_id = $1::text::uuid", "remove retained Memory revisions"),
        ("DELETE FROM public.memory_sources WHERE item_id = $1::text::uuid", "remove Memory provenance excerpts"),
        ("DELETE FROM public.memory_usages WHERE item_id = $1::text::uuid", "remove Memory usages"),
        ("DELETE FROM public.memory_urls WHERE memory_node_id = $1::text::uuid", "remove Memory resource associations"),
        ("DELETE FROM public.memory_links WHERE source_item_id = $1::text::uuid OR target_item_id = $1::text::uuid", "remove Memory graph links"),
        ("DELETE FROM public.memory_associations WHERE item_a_id = $1::text::uuid OR item_b_id = $1::text::uuid", "remove Memory graph associations"),
    ] {
        query(sql)
            .bind(item)
            .execute(&mut **tx)
            .await
            .map_err(|error| sql_diagnostic(database, stage, &error))?;
    }
    query(
        "UPDATE public.memory_candidates c
         SET title = 'Forgotten memory', content = '[forgotten]', keywords = '[]', status = 'rejected',
             metadata = jsonb_build_object('forget_kind', 'retention', 'forgotten_content_hash', i.content_hash),
             updated_at = now()
         FROM public.memory_items i WHERE i.id = $1::text::uuid AND c.target_item_id = i.id",
    )
    .bind(item)
    .execute(&mut **tx)
    .await
    .map_err(|error| sql_diagnostic(database, "redact retained Memory acquisition evidence", &error))?;
    query(
        "UPDATE public.memory_items
         SET title = 'Forgotten memory', search_text = '', semantic_fingerprint = '',
             metadata = '{}', keywords = '[]', primary_url = NULL, file_sha256 = NULL,
             file_media_type = NULL, file_size_bytes = NULL, content_hash = $2, size_bytes = 0,
             content = '', resource_id = 'forgotten', deleted_at = now(), deleted_by = NULL,
             lock_version = lock_version + 1,
             source_managed = $3 OR owner_agent_id IS NULL,
             managed_source_kind = CASE WHEN $3 OR owner_agent_id IS NULL THEN managed_source_kind END,
             managed_source_ref = CASE WHEN $3 OR owner_agent_id IS NULL THEN managed_source_ref END
         WHERE id = $1::text::uuid",
    )
    .bind(item)
    .bind(EMPTY_HASH)
    .bind(retain_catalogue_source)
    .execute(&mut **tx)
    .await
    .map_err(|error| sql_diagnostic(database, "retire the exact derived Memory item", &error))?;
    Ok(())
}

async fn detach_orphan_pointer(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, item: &str, kind: &str, source_ref: &str,
) -> Result<(), String> {
    if kind == "agent" {
        let id = source_ref.strip_prefix("agent:").unwrap_or(source_ref).trim();
        if let Ok(id) = id.parse::<i32>()
            && id > 0
        {
            query("UPDATE public.agents SET memory_item_id = NULL, updated_at = now()
                   WHERE id = $1 AND memory_item_id = $2::text::uuid")
                .bind(id).bind(item).execute(&mut **tx).await
                .map_err(|error| sql_diagnostic(database, "detach a retired agent Memory projection", &error))?;
        }
        return Ok(());
    }
    let (sql, prefix) = match kind {
        "goal" => ("UPDATE public.goals SET memory_item_id = NULL
                    WHERE id = CASE WHEN pg_input_is_valid($1::text, 'uuid') THEN $1::text::uuid END
                      AND memory_item_id = $2::text::uuid", "goal:"),
        "goal_cycle" => ("UPDATE public.goal_cycles SET memory_item_id = NULL, updated_at = now()
                          WHERE id = CASE WHEN pg_input_is_valid($1::text, 'uuid') THEN $1::text::uuid END
                            AND memory_item_id = $2::text::uuid", "goal-cycle:"),
        _ => return Err("Unsupported orphan Memory projection owner".into()),
    };
    let source_id = source_ref.strip_prefix(prefix).unwrap_or(source_ref);
    let id = source_id.strip_prefix("urn:uuid:").unwrap_or(source_id);
    query(sql)
        .bind(id)
        .bind(item)
        .execute(&mut **tx)
        .await
        .map_err(|error| sql_diagnostic(database, "detach a retired Memory projection pointer", &error))?;
    Ok(())
}

pub async fn reconcile(context: ReconcileContext<'_>) -> Result<(), String> {
    let database = context.database;
    let mut connection = database.connect_for_write("galaris-dbadmin-memory-retention").await?;
    let mut cursor: Option<String> = None;
    loop {
        let mut tx = connection.begin().await
            .map_err(|error| sql_diagnostic(database, "begin stale Goal cycle page", &error))?;
        let rows = query(STALE_CYCLES)
            .bind(cursor.as_deref())
            .bind(CYCLE_WINDOW)
            .bind(BATCH_SIZE)
            .fetch_all(&mut *tx)
            .await
            .map_err(|error| sql_diagnostic(database, "select Goal cycles outside their recent window", &error))?;
        for row in &rows {
            let cycle: &str = row.get("id");
            let pointer: &str = row.get("memory_item_id");
            let source_ref = format!("goal-cycle:{cycle}");
            if let Some(item) = find_projection(&mut tx, database, "goal_cycle", &source_ref, pointer).await? {
                retire(&mut tx, database, &item, "goal_cycle", &source_ref).await?;
            }
            query("UPDATE public.goal_cycles SET memory_item_id = NULL, updated_at = now()
                   WHERE id = $1::text::uuid AND memory_item_id = $2::text::uuid")
                .bind(cycle)
                .bind(pointer)
                .execute(&mut *tx)
                .await
                .map_err(|error| sql_diagnostic(database, "detach the stale Goal cycle projection", &error))?;
            cursor = Some(cycle.to_owned());
        }
        tx.commit().await.map_err(|error| sql_diagnostic(database, "commit stale Goal cycle page", &error))?;
        (context.report)(ReconcileEvent::Progress)?;
        if rows.len() < BATCH_SIZE as usize {
            break;
        }
    }

    let mut cursor: Option<String> = None;
    loop {
        let mut tx = connection.begin().await
            .map_err(|error| sql_diagnostic(database, "begin orphan Memory projection page", &error))?;
        let rows = query(ORPHANS)
            .bind(cursor.as_deref())
            .bind(CYCLE_WINDOW)
            .bind(BATCH_SIZE)
            .fetch_all(&mut *tx)
            .await
            .map_err(|error| sql_diagnostic(database, "select orphan source-managed Memory projections", &error))?;
        for row in &rows {
            let item: &str = row.get("id");
            let kind: &str = row.get("kind");
            let source_ref: &str = row.get("source_ref");
            retire(&mut tx, database, item, kind, source_ref).await?;
            detach_orphan_pointer(&mut tx, database, item, kind, source_ref).await?;
            cursor = Some(item.to_owned());
        }
        tx.commit().await.map_err(|error| sql_diagnostic(database, "commit orphan Memory projection page", &error))?;
        (context.report)(ReconcileEvent::Progress)?;
        if rows.len() < BATCH_SIZE as usize {
            return Ok(());
        }
    }
}
