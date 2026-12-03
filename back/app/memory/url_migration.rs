//! Preserve URL associations before the legacy catalogue column is removed.

use galaris_database::{Postgres, Settings, Transaction, query, query_scalar};
use galaris_dbadmin::native_action::{ActionSpec, NativeAction, Trigger, sql_diagnostic};

pub(super) struct UrlAssociations;

impl NativeAction for UrlAssociations {
    fn spec(&self) -> ActionSpec {
        ActionSpec {
            key: "app.memory.url_associations",
            phase: "after_expand",
            checksum: "single-memory-url-relation-v1",
            required: true,
            compatible_checksums: &[],
            requires_schema: &[
                "memory_urls",
                "memory_items.primary_url",
                "memory_revisions.metadata",
                "memory_sources.metadata",
                "file_catalog_entries.memory_url_id",
            ],
            when_any: &[
                Trigger::TableAdded("memory_urls"),
                Trigger::ColumnRemoved("file_catalog_entries.memory_item_id"),
            ],
        }
    }

    async fn satisfied(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        database: &Settings,
    ) -> Result<bool, String> {
        if legacy_catalogue(tx, database).await? {
            let pending: bool = query_scalar(
                "SELECT EXISTS (
                   SELECT 1 FROM public.file_catalog_entries entry
                   LEFT JOIN public.memory_urls location ON location.id=entry.memory_url_id
                   WHERE entry.present AND entry.memory_item_id IS NOT NULL AND
                     (location.id IS NULL OR location.memory_node_id<>entry.memory_item_id OR location.url<>entry.uri)
                 )",
            )
            .fetch_one(&mut **tx)
            .await
            .map_err(|error| sql_diagnostic(database, "verify historical file catalogue bindings", &error))?;
            if pending {
                return Ok(false);
            }
        }
        query_scalar(
            "SELECT NOT (
              EXISTS (SELECT 1 FROM public.memory_items WHERE metadata ?| ARRAY['resource_uri', 'resource_uris'])
              OR EXISTS (SELECT 1 FROM public.memory_revisions WHERE metadata ?| ARRAY['resource_uri', 'resource_uris'])
              OR EXISTS (SELECT 1 FROM public.memory_sources WHERE metadata ?| ARRAY['resource_uri', 'resource_uris'])
              OR EXISTS (SELECT 1 FROM public.memory_sources WHERE source_kind IN ('resource', 'attachment') AND strpos(source_ref, '://')>0)
              OR EXISTS (SELECT 1 FROM public.memory_items node WHERE
                (node.primary_url IS NULL AND EXISTS (SELECT 1 FROM public.memory_urls WHERE memory_node_id=node.id))
                OR (node.primary_url IS NOT NULL AND NOT EXISTS (
                    SELECT 1 FROM public.memory_urls WHERE memory_node_id=node.id AND url=node.primary_url)))
            )",
        )
        .fetch_one(&mut **tx)
        .await
        .map_err(|error| sql_diagnostic(database, "verify canonical Memory URL associations", &error))
    }

    async fn apply(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        database: &Settings,
        _previously_completed: bool,
    ) -> Result<(), String> {
        if legacy_catalogue(tx, database).await? {
            run(tx, database, "retain observed file catalogue URLs",
                "INSERT INTO public.memory_urls (id, memory_node_id, url)
                 SELECT gen_random_uuid(), candidate.memory_item_id, candidate.uri
                 FROM (SELECT DISTINCT memory_item_id, uri FROM public.file_catalog_entries
                       WHERE memory_item_id IS NOT NULL AND present) candidate
                 WHERE NOT EXISTS (SELECT 1 FROM public.memory_urls location
                     WHERE location.memory_node_id=candidate.memory_item_id AND location.url=candidate.uri)",
            ).await?;
            run(tx, database, "link live file observations to canonical URLs",
                "UPDATE public.file_catalog_entries entry SET memory_url_id=location.id
                 FROM public.memory_urls location
                 WHERE entry.present AND entry.memory_item_id=location.memory_node_id
                   AND entry.uri=location.url AND entry.memory_url_id IS NULL",
            ).await?;
        }
        // Live file catalogue observations supersede their historical links.
        // Personal Memory retains all independently attached URL evidence.
        run(tx, database, "retain prior Memory URL evidence",
            "INSERT INTO public.memory_urls (id, memory_node_id, url)
             SELECT gen_random_uuid(), candidate.node_id, candidate.url
             FROM (
                SELECT DISTINCT node.id node_id, evidence.url
                FROM public.memory_items node CROSS JOIN LATERAL (
                    SELECT node.metadata->>'resource_uri' url
                    WHERE jsonb_typeof(node.metadata->'resource_uri')='string'
                    UNION
                    SELECT jsonb_array_elements_text(CASE
                      WHEN jsonb_typeof(node.metadata->'resource_uris')='array'
                      THEN node.metadata->'resource_uris' ELSE '[]'::jsonb END)
                    UNION
                    SELECT source_ref FROM public.memory_sources
                    WHERE item_id=node.id AND source_kind IN ('resource', 'attachment')
                      AND strpos(source_ref, '://')>0
                ) evidence
                WHERE node.managed_source_kind IS DISTINCT FROM 'file_catalogue'
                  AND evidence.url IS NOT NULL AND evidence.url<>''
             ) candidate
             WHERE NOT EXISTS (SELECT 1 FROM public.memory_urls location
                 WHERE location.memory_node_id=candidate.node_id AND location.url=candidate.url)",
        ).await?;
        run(tx, database, "remove redundant URL provenance",
            "DELETE FROM public.memory_sources WHERE source_kind IN ('resource', 'attachment')
             AND strpos(source_ref, '://')>0",
        ).await?;
        run(tx, database, "preserve the preferred Memory URL",
            "UPDATE public.memory_items node SET primary_url=coalesce(
              (SELECT location.url FROM public.memory_urls location
               WHERE location.memory_node_id=node.id AND location.url=node.metadata->>'resource_uri' LIMIT 1),
              (SELECT location.url FROM public.memory_urls location
               WHERE location.memory_node_id=node.id ORDER BY location.url LIMIT 1))
             WHERE node.primary_url IS NULL",
        ).await?;
        for table in ["memory_items", "memory_revisions", "memory_sources"] {
            // Only the fixed table list participates; no identifier or value
            // from a legacy record is ever part of the SQL structure.
            let sql = format!(
                "UPDATE public.{table} SET metadata=metadata-'resource_uri'-'resource_uris'
                 WHERE metadata ?| ARRAY['resource_uri', 'resource_uris']"
            );
            run(tx, database, "retire duplicate Memory URL metadata", &sql).await?;
        }
        Ok(())
    }
}

async fn legacy_catalogue(
    tx: &mut Transaction<'_, Postgres>,
    database: &Settings,
) -> Result<bool, String> {
    query_scalar(
        "SELECT EXISTS (
           SELECT 1 FROM information_schema.columns WHERE table_schema='public'
             AND table_name='file_catalog_entries' AND column_name='memory_item_id'
         )",
    )
    .fetch_one(&mut **tx)
    .await
    .map_err(|error| sql_diagnostic(database, "inspect the legacy file catalogue association", &error))
}

async fn run(
    tx: &mut Transaction<'_, Postgres>,
    database: &Settings,
    stage: &str,
    sql: &str,
) -> Result<(), String> {
    query(sql)
        .execute(&mut **tx)
        .await
        .map(|_| ())
        .map_err(|error| sql_diagnostic(database, stage, &error))
}
