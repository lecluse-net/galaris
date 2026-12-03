//! Preserve file evidence while Atlas installs current URL and Task constraints.

use galaris_database::{Postgres, Settings, Transaction, query, query_scalar};
use galaris_dbadmin::native_action::{ActionSpec, Catalogue, NativeAction, Trigger, sql_diagnostic};

const LEGACY_AUDIT_COLUMN: &str = "SELECT EXISTS (
    SELECT 1 FROM information_schema.columns WHERE table_schema='galaris_migration'
     AND table_name='memory_usage_orphan_tasks' AND column_name='usage_id')";
const ORPHANS: &str = "usage.task_id IS NOT NULL
    AND NOT EXISTS (SELECT 1 FROM public.tasks WHERE id=usage.task_id)";
const BLANK_URLS: &str = "SELECT EXISTS(SELECT 1 FROM public.memory_urls WHERE length(btrim(url))=0)";
const DUPLICATE_URLS: &str = "SELECT EXISTS (
    SELECT 1 FROM public.memory_urls GROUP BY memory_node_id,url HAVING count(*)>1)";
const MISSING_PRIMARY: &str = "SELECT EXISTS (
    SELECT 1 FROM public.memory_items node WHERE node.primary_url IS NOT NULL AND (
        length(btrim(node.primary_url))=0 OR NOT EXISTS (
            SELECT 1 FROM public.memory_urls WHERE memory_node_id=node.id AND url=node.primary_url)))";

async fn exists(tx: &mut Transaction<'_, Postgres>, db: &Settings, stage: &str, sql: &str) -> Result<bool, String> {
    query_scalar(sql).fetch_one(&mut **tx).await.map_err(|error| sql_diagnostic(db, stage, &error))
}

async fn has_column(tx: &mut Transaction<'_, Postgres>, db: &Settings, table: &str, column: &str) -> Result<bool, String> {
    query_scalar(
        "SELECT EXISTS(SELECT 1 FROM information_schema.columns
         WHERE table_schema='public' AND table_name=$1 AND column_name=$2)",
    ).bind(table).bind(column).fetch_one(&mut **tx).await
        .map_err(|error| sql_diagnostic(db, "inspect a legacy Memory reference column", &error))
}

async fn run(tx: &mut Transaction<'_, Postgres>, db: &Settings, stage: &str, sql: &str) -> Result<(), String> {
    query(sql).execute(&mut **tx).await.map(|_| ()).map_err(|error| sql_diagnostic(db, stage, &error))
}

async fn has_orphans(tx: &mut Transaction<'_, Postgres>, db: &Settings) -> Result<bool, String> {
    if !has_column(tx, db, "memory_usages", "task_id").await? {
        return Ok(false);
    }
    if !has_column(tx, db, "tasks", "id").await? {
        if exists(tx, db, "inspect legacy usage Task references",
            "SELECT EXISTS(SELECT 1 FROM public.memory_usages WHERE task_id IS NOT NULL)").await? {
            return Err("cannot verify legacy Memory usage references before the Task source is present".into());
        }
        return Ok(false);
    }
    exists(tx, db, "verify historical Memory usage Task references", &format!(
        "SELECT EXISTS (SELECT 1 FROM public.memory_usages usage WHERE {ORPHANS})"
    )).await
}

pub(super) struct References;

impl NativeAction for References {
    fn spec(&self) -> ActionSpec {
        ActionSpec {
            key: "app.memory.reference_integrity", phase: "before_expand",
            checksum: "preserve-urls-and-orphan-task-audit-v2",
            compatible_checksums: &["preserve-urls-and-orphan-task-audit-v1"],
            required: true, requires_schema: &[],
            when_any: &[
                Trigger::DefinitionTarget("memory_urls", "uq_memory_urls_node_url"),
                Trigger::DefinitionTarget("memory_items", "fk_memory_items_primary_url"),
                Trigger::DefinitionKindTarget("memory_usages", "foreign_key"),
            ],
        }
    }

    async fn satisfied(&self, tx: &mut Transaction<'_, Postgres>, db: &Settings) -> Result<bool, String> {
        if exists(tx, db, "inspect the legacy Memory usage audit column", LEGACY_AUDIT_COLUMN).await?
            || has_orphans(tx, db).await?
        {
            return Ok(false);
        }
        if !has_column(tx, db, "memory_urls", "id").await? {
            return Ok(true);
        }
        if exists(tx, db, "verify unique Memory URL associations", DUPLICATE_URLS).await?
            || exists(tx, db, "verify nonempty Memory URL associations", BLANK_URLS).await?
        {
            return Ok(false);
        }
        Ok(!has_column(tx, db, "memory_items", "primary_url").await?
            || !exists(tx, db, "verify primary Memory URLs have an association", MISSING_PRIMARY).await?)
    }

    async fn apply(
        &self, tx: &mut Transaction<'_, Postgres>, db: &Settings, _previously_completed: bool,
    ) -> Result<(), String> {
        if exists(tx, db, "inspect the legacy Memory usage audit column", LEGACY_AUDIT_COLUMN).await? {
            run(tx, db, "retain the historic Memory usage audit column",
                "ALTER TABLE galaris_migration.memory_usage_orphan_tasks RENAME COLUMN usage_id TO id").await?;
        }
        if has_orphans(tx, db).await? {
            // Freeze Task identities and usage rows before archiving the
            // original references. A concurrent change cannot be detached
            // from its corresponding receipt.
            run(tx, db, "freeze legacy Memory usage Task references",
                "LOCK TABLE public.tasks IN SHARE MODE").await?;
            run(tx, db, "freeze legacy Memory usage rows",
                "LOCK TABLE public.memory_usages IN SHARE ROW EXCLUSIVE MODE").await?;
            run(tx, db, "ensure Memory usage audit schema", "CREATE SCHEMA IF NOT EXISTS galaris_migration").await?;
            run(tx, db, "ensure Memory usage audit table",
                "CREATE TABLE IF NOT EXISTS galaris_migration.memory_usage_orphan_tasks (id uuid PRIMARY KEY, task_ref uuid NOT NULL)").await?;
            run(tx, db, "archive missing Task identities from Memory usage", &format!(
                "INSERT INTO galaris_migration.memory_usage_orphan_tasks(id,task_ref)
                 SELECT usage.id,usage.task_id FROM public.memory_usages usage WHERE {ORPHANS}
                 ON CONFLICT(id) DO NOTHING"
            )).await?;
            let conflict = exists(tx, db, "verify the Memory usage audit matches the legacy source", &format!(
                "SELECT EXISTS(SELECT 1 FROM public.memory_usages usage
                 JOIN galaris_migration.memory_usage_orphan_tasks audit ON audit.id=usage.id
                 WHERE ({ORPHANS}) AND audit.task_ref IS DISTINCT FROM usage.task_id)"
            )).await?;
            if conflict {
                return Err("conflicting Task identity in the historical Memory usage audit".into());
            }
            run(tx, db, "detach only archived unresolved Task references", &format!(
                "UPDATE public.memory_usages usage SET task_id=NULL WHERE {ORPHANS}"
            )).await?;
        }
        if !has_column(tx, db, "memory_urls", "id").await? {
            return Ok(());
        }
        let primary = has_column(tx, db, "memory_items", "primary_url").await?;
        let catalogue = has_column(tx, db, "file_catalog_entries", "memory_url_id").await?;
        // The archive and the URL updates are one transaction. In particular
        // a writer cannot attach a file to a duplicate between rebind/delete.
        if catalogue {
            run(tx, db, "freeze file observation bindings during URL repair",
                "LOCK TABLE public.file_catalog_entries IN SHARE ROW EXCLUSIVE MODE").await?;
        }
        if primary {
            run(tx, db, "freeze primary URLs during URL repair",
                "LOCK TABLE public.memory_items IN SHARE ROW EXCLUSIVE MODE").await?;
        }
        run(tx, db, "freeze URL associations during repair",
            "LOCK TABLE public.memory_urls IN SHARE ROW EXCLUSIVE MODE").await?;
        if primary {
            run(tx, db, "clear blank primary Memory URLs",
                "UPDATE public.memory_items SET primary_url=NULL WHERE length(btrim(primary_url))=0").await?;
        }
        if catalogue {
            run(tx, db, "detach blank URL associations from file observations",
                "UPDATE public.file_catalog_entries SET memory_url_id=NULL
                 WHERE memory_url_id IN (SELECT id FROM public.memory_urls WHERE length(btrim(url))=0)").await?;
        }
        run(tx, db, "remove blank Memory URL associations",
            "DELETE FROM public.memory_urls WHERE length(btrim(url))=0").await?;
        if catalogue {
            run(tx, db, "rebind file observations to the canonical Memory URL",
                "WITH locations AS (SELECT id, first_value(id) OVER (
                    PARTITION BY memory_node_id,url ORDER BY id) canonical FROM public.memory_urls)
                 UPDATE public.file_catalog_entries entry SET memory_url_id=locations.canonical
                 FROM locations WHERE entry.memory_url_id=locations.id AND locations.id<>locations.canonical").await?;
        }
        run(tx, db, "deduplicate Memory URLs after rebinding observations",
            "WITH locations AS (SELECT id, row_number() OVER (
                PARTITION BY memory_node_id,url ORDER BY id) ordinal FROM public.memory_urls)
             DELETE FROM public.memory_urls duplicate USING locations
             WHERE duplicate.id=locations.id AND locations.ordinal>1").await?;
        if primary {
            run(tx, db, "retain the preferred Memory URL as an association",
                "INSERT INTO public.memory_urls(id,memory_node_id,url)
                 SELECT gen_random_uuid(),node.id,node.primary_url FROM public.memory_items node
                 WHERE node.primary_url IS NOT NULL AND NOT EXISTS (
                     SELECT 1 FROM public.memory_urls WHERE memory_node_id=node.id AND url=node.primary_url)").await?;
        }
        Ok(())
    }
}

pub(super) struct FileAttributes;

// Each attribute chooses its first useful observation so a descriptor without
// a size cannot mask another observation's known size.
const DESCRIPTORS: &str = "SELECT node.id, entry.id AS entry, entry.present,
           coalesce(location.url=node.primary_url, false) AS preferred,
           entry.descriptor->>'media_type' AS media_type,
           CASE WHEN jsonb_typeof(entry.descriptor->'size')='number'
             AND (entry.descriptor->>'size') ~ '^[0-9]{1,18}$'
             THEN (entry.descriptor->>'size')::bigint END AS file_size
      FROM public.memory_items node JOIN public.memory_urls location ON node.id=location.memory_node_id
      JOIN public.file_catalog_entries entry ON entry.memory_url_id=location.id
      WHERE node.node_kind='file' AND (node.file_media_type IS NULL OR node.file_size_bytes IS NULL)";
const LEGACY_ATTRIBUTES: &str = "metadata ?| ARRAY['resource_media_type','resource_size_bytes']";

impl NativeAction for FileAttributes {
    fn spec(&self) -> ActionSpec {
        ActionSpec {
            key: "app.memory.file_attributes", phase: "after_expand",
            checksum: "dedicated-original-file-attributes-v1",
            compatible_checksums: &[], required: true,
            requires_schema: &["memory_items.file_media_type", "memory_items.file_size_bytes",
                "memory_urls", "file_catalog_entries.memory_url_id"],
            when_any: &[Trigger::ColumnAdded("memory_items.file_media_type"), Trigger::ColumnAdded("memory_items.file_size_bytes")],
        }
    }

    async fn satisfied(&self, tx: &mut Transaction<'_, Postgres>, db: &Settings) -> Result<bool, String> {
        exists(tx, db, "verify historical file attributes", &format!(
            "SELECT NOT(EXISTS(SELECT 1 FROM public.memory_items WHERE {LEGACY_ATTRIBUTES})
                OR EXISTS(SELECT 1 FROM ({DESCRIPTORS}) candidate
                  JOIN public.memory_items node ON node.id=candidate.id WHERE
                    (node.file_media_type IS NULL AND candidate.media_type IS NOT NULL)
                    OR (node.file_size_bytes IS NULL AND candidate.file_size IS NOT NULL)))"
        )).await
    }

    async fn apply(
        &self, tx: &mut Transaction<'_, Postgres>, db: &Settings, _previously_completed: bool,
    ) -> Result<(), String> {
        run(tx, db, "move historical file attributes out of Memory metadata", &format!(
            "UPDATE public.memory_items SET
                file_media_type=coalesce(file_media_type, metadata->>'resource_media_type'),
                file_size_bytes=coalesce(file_size_bytes, CASE
                    WHEN jsonb_typeof(metadata->'resource_size_bytes')='number'
                     AND (metadata->>'resource_size_bytes') ~ '^[0-9]{{1,18}}$'
                    THEN (metadata->>'resource_size_bytes')::bigint END),
                metadata=metadata-'resource_media_type'-'resource_size_bytes'
             WHERE {LEGACY_ATTRIBUTES}"
        )).await?;
        run(tx, db, "backfill missing attributes from existing file observations", &format!(
            "WITH observations AS MATERIALIZED ({DESCRIPTORS}), proposed AS (
                SELECT id,
                       (array_agg(media_type ORDER BY present DESC,preferred DESC,entry)
                         FILTER (WHERE media_type IS NOT NULL))[1] AS media_type,
                       (array_agg(file_size ORDER BY present DESC,preferred DESC,entry)
                         FILTER (WHERE file_size IS NOT NULL))[1] AS file_size
                FROM observations GROUP BY id
             )
             UPDATE public.memory_items node
             SET file_media_type=coalesce(node.file_media_type,proposed.media_type),
                 file_size_bytes=coalesce(node.file_size_bytes,proposed.file_size)
             FROM proposed WHERE node.id=proposed.id AND (
                (node.file_media_type IS NULL AND proposed.media_type IS NOT NULL) OR
                (node.file_size_bytes IS NULL AND proposed.file_size IS NOT NULL))"
        )).await
    }
}

pub(super) fn register(catalogue: &mut Catalogue) -> Result<(), String> {
    catalogue.register("app.memory.references", References)?;
    catalogue.register("app.memory.references", FileAttributes)
}
