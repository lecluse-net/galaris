//! Preserve the legacy Memory/Document split archive before Atlas expands.

use std::collections::BTreeMap;

use galaris_database::{Postgres, Settings, Transaction, query, query_scalar};
use galaris_dbadmin::native_action::{ActionSpec, NativeAction, Trigger, sql_diagnostic};

use super::relation_exists;

const ROWS: &str = "galaris_migration.memory_document_split_rows";
const MANIFEST: &str = "galaris_migration.memory_document_split_manifest";
const DAMAGED: &str = "Document migration archive is damaged; original archive preserved";
const SOURCES: &[&str] = &[
    "memory_items", "memory_revisions", "memory_item_grants", "document_user_grants",
    "document_team_grants", "documents", "document_revisions", "memory_summary_revisions",
];

pub(super) struct SplitArchive;

impl NativeAction for SplitArchive {
    fn spec(&self) -> ActionSpec {
        ActionSpec {
            key: "app.memory.document_split_backup", phase: "before_expand",
            checksum: "immutable-memory-items-revisions-grants-before-documents-v1",
            compatible_checksums: &[], required: true, requires_schema: &[],
            when_any: &[
                Trigger::TableAdded("documents"),
                Trigger::ColumnRemoved("memory_items.document_type"),
                Trigger::ColumnRemoved("memory_items.filename"),
                Trigger::ColumnRemoved("memory_items.visibility"),
                Trigger::ColumnRemoved("memory_items.global_access"),
                Trigger::ColumnRemoved("memory_items.group_access"),
            ],
        }
    }

    async fn satisfied(
        &self, tx: &mut Transaction<'_, Postgres>, database: &Settings,
    ) -> Result<bool, String> {
        verified(tx, database).await
    }

    async fn apply(
        &self, tx: &mut Transaction<'_, Postgres>, database: &Settings, previously_completed: bool,
    ) -> Result<(), String> {
        // The manifest owns this archive forever. Refuse missing evidence on
        // either side instead of certifying a replacement from current rows.
        if relation_exists(tx, database, MANIFEST).await?
            && has_rows(tx, database, MANIFEST).await?
        {
            return if verified(tx, database).await? { Ok(()) } else { Err(DAMAGED.into()) };
        }
        if previously_completed || (relation_exists(tx, database, ROWS).await? && has_rows(tx, database, ROWS).await?) {
            return Err(DAMAGED.into());
        }
        for statement in [
            "CREATE SCHEMA IF NOT EXISTS galaris_migration",
            "CREATE TABLE IF NOT EXISTS galaris_migration.memory_document_split_rows (
                id uuid PRIMARY KEY DEFAULT gen_random_uuid(), table_name text NOT NULL,
                row_key text NOT NULL, snapshot jsonb NOT NULL, digest text NOT NULL,
                UNIQUE (table_name, row_key)
            )",
            "CREATE TABLE IF NOT EXISTS galaris_migration.memory_document_split_manifest (
                id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
                archive_key text NOT NULL UNIQUE CHECK (archive_key = 'documents'),
                created_at timestamptz NOT NULL DEFAULT now(), row_counts jsonb NOT NULL,
                transferred boolean NOT NULL DEFAULT false
            )",
            "CREATE INDEX IF NOT EXISTS ix_memory_document_split_resources
                ON galaris_migration.memory_document_split_rows
                    ((snapshot->>'provider_code'), (snapshot->>'resource_id'))
                WHERE snapshot->>'resource_id' IS NOT NULL",
        ] {
            execute(tx, database, "prepare the historical Document archive", statement).await?;
        }

        let mut counts = BTreeMap::new();
        let mut present = Vec::new();
        // Freeze all participating sources before copying the first table.
        // The table names come only from the fixed historical catalogue.
        for &table in SOURCES {
            if relation_exists(tx, database, &format!("public.{table}")).await? {
                execute(tx, database, "lock a historical Document source",
                    &format!("LOCK TABLE public.{table} IN SHARE MODE")).await?;
                present.push(table);
            } else {
                counts.insert(table, 0);
            }
        }
        for table in present {
            query(&format!(
                "INSERT INTO {ROWS} (table_name,row_key,snapshot,digest)
                 SELECT $1,id::text,to_jsonb(source),encode(sha256(convert_to(to_jsonb(source)::text,'UTF8')),'hex')
                 FROM public.{table} source",
            )).bind(table).execute(&mut **tx).await
                .map_err(|error| sql_diagnostic(database, "copy historical Document source rows", &error))?;
            counts.insert(table, count(tx, database, &format!("SELECT count(*) FROM public.{table}")).await?);
        }
        execute(tx, database, "preserve archived Document bodies and attachments", &format!(
            "WITH archived_refs AS (
                SELECT snapshot->>'provider_code' AS provider, snapshot->>'resource_id' AS resource FROM {ROWS}
                UNION
                SELECT 'native', attachment->>'id' FROM {ROWS}, LATERAL jsonb_array_elements(
                    CASE WHEN jsonb_typeof(snapshot->'metadata'->'document_attachments')='array'
                         THEN snapshot->'metadata'->'document_attachments' ELSE '[]'::jsonb END ||
                    CASE WHEN jsonb_typeof(snapshot->'metadata'->'retained_document_attachments')='array'
                         THEN snapshot->'metadata'->'retained_document_attachments' ELSE '[]'::jsonb END
                ) attachment
             ), resources AS (
                SELECT provider || ':' || resource AS key,
                       jsonb_build_object('provider_code',provider,'resource_id',resource) AS snapshot
                FROM archived_refs WHERE provider IS NOT NULL AND resource IS NOT NULL AND resource<>''
             )
             INSERT INTO {ROWS} (table_name,row_key,snapshot,digest)
             SELECT 'resource_references',key,snapshot,encode(sha256(convert_to(snapshot::text,'UTF8')),'hex')
             FROM resources",
        )).await?;
        counts.insert("resource_references",
            count(tx, database, &format!("SELECT count(*) FROM {ROWS} WHERE table_name='resource_references'")).await?);
        let counts = serde_json::to_value(counts).map_err(|_| "encode the historical Document archive counts")?;
        query(&format!("INSERT INTO {MANIFEST}(archive_key,row_counts) VALUES ('documents',$1)"))
            .bind(counts).execute(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "seal the historical Document archive counts", &error))?;
        if !verified(tx, database).await? {
            return Err("Document migration archive could not be verified".into());
        }
        Ok(())
    }
}

async fn verified(tx: &mut Transaction<'_, Postgres>, database: &Settings) -> Result<bool, String> {
    if !relation_exists(tx, database, MANIFEST).await? || !relation_exists(tx, database, ROWS).await? {
        return Ok(false);
    }
    query_scalar(&format!(
        "SELECT EXISTS(SELECT 1 FROM {MANIFEST} WHERE archive_key='documents')
         AND NOT EXISTS(SELECT 1 FROM {ROWS}
            WHERE digest<>encode(sha256(convert_to(snapshot::text,'UTF8')),'hex'))
         AND NOT EXISTS(
            SELECT 1 FROM (
                SELECT key AS table_name,value::bigint AS expected FROM {MANIFEST},jsonb_each_text(row_counts)
            ) expected FULL JOIN (
                SELECT table_name,count(*) AS actual FROM {ROWS} GROUP BY table_name
            ) actual USING(table_name)
            WHERE coalesce(expected,0)<>coalesce(actual,0) OR expected IS NULL
         )",
    )).fetch_one(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "verify historical Document archive digests and counts", &error))
}

async fn has_rows(tx: &mut Transaction<'_, Postgres>, database: &Settings, table: &str) -> Result<bool, String> {
    query_scalar(&format!("SELECT EXISTS(SELECT 1 FROM {table})")).fetch_one(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "inspect the historical Document archive", &error))
}

async fn count(tx: &mut Transaction<'_, Postgres>, database: &Settings, sql: &str) -> Result<i64, String> {
    query_scalar(sql).fetch_one(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "count historical Document source rows", &error))
}

async fn execute(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, stage: &str, sql: &str,
) -> Result<(), String> {
    query(sql).execute(&mut **tx).await.map(|_| ()).map_err(|error| sql_diagnostic(database, stage, &error))
}
