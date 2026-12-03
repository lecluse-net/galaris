//! Archive the former Memory-owned Document sources before schema expansion.

use galaris_database::{Postgres, Settings, Transaction, query, query_scalar};
use galaris_dbadmin::native_action::{ActionSpec, NativeAction, Trigger, sql_diagnostic};

use super::{INDEPENDENCE, relation_exists};

const ARCHIVE: &str = "galaris_migration.document_independence_rows";
const MANIFEST: &str = "galaris_migration.document_independence_manifest";
const INTEGRITY: &str = "Document independence archive integrity check failed";
const NULLABLE_TRIGGERS: &[Trigger] = &[
    Trigger::ColumnRemoved("memory_items.share_id"), Trigger::ColumnRemoved("memory_items.share_kind"),
];
const SOURCES: &[&str] = &[
    "documents", "document_revisions", "document_tags", "memory_items", "memory_revisions",
    "memory_summary_revisions", "memory_sources", "memory_urls", "memory_item_grants",
    "document_user_grants", "document_team_grants", "share_configs", "share_grants", "memory_automation_jobs",
];

pub(super) enum Preparation {
    Preserve,
    NullableMemoryPolicy,
}

impl NativeAction for Preparation {
    fn spec(&self) -> ActionSpec {
        let (key, checksum, when_any) = match self {
            Self::Preserve => (
                "app.document.independence_preserve", "autonomous-document-resources-and-owned-shared-summaries-v1", INDEPENDENCE,
            ),
            Self::NullableMemoryPolicy => (
                "app.document.independence_memory_policy_nullable", "verified-archive-nullable-retired-memory-policy-columns-v1",
                NULLABLE_TRIGGERS,
            ),
        };
        ActionSpec { key, phase: "before_expand", checksum, required: true, compatible_checksums: &[], requires_schema: &[], when_any }
    }

    async fn satisfied(
        &self, tx: &mut Transaction<'_, Postgres>, database: &Settings,
    ) -> Result<bool, String> {
        match self {
            Self::Preserve => archive_verified(tx, database).await,
            Self::NullableMemoryPolicy => Ok(required_policy_columns(tx, database).await?.is_empty()),
        }
    }

    async fn apply(
        &self, tx: &mut Transaction<'_, Postgres>, database: &Settings, _previously_completed: bool,
    ) -> Result<(), String> {
        capture_and_verify(tx, database).await?;
        if matches!(self, Self::NullableMemoryPolicy) {
            // Both sides of the old key can now be consistent but still have
            // deferred trigger events. PostgreSQL rejects DDL until validated.
            execute(tx, database, "validate deferred legacy Memory policy constraints", "SET CONSTRAINTS ALL IMMEDIATE").await?;
            for column in required_policy_columns(tx, database).await? {
                let statement = match column.as_str() {
                    "share_id" => "ALTER TABLE public.memory_items ALTER COLUMN share_id DROP NOT NULL",
                    "share_kind" => "ALTER TABLE public.memory_items ALTER COLUMN share_kind DROP NOT NULL",
                    _ => return Err("unexpected legacy Memory policy column".into()),
                };
                execute(tx, database, "relax legacy Memory policy column", statement).await?;
            }
        }
        Ok(())
    }
}

async fn required_policy_columns(tx: &mut Transaction<'_, Postgres>, database: &Settings) -> Result<Vec<String>, String> {
    query_scalar("SELECT column_name::text FROM information_schema.columns
         WHERE table_schema='public' AND table_name='memory_items'
           AND column_name IN ('share_id','share_kind') AND is_nullable='NO' ORDER BY column_name")
        .fetch_all(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "inspect retired Memory policy columns", &error))
}

async fn execute(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, stage: &str, statement: &str,
) -> Result<(), String> {
    query(statement).execute(&mut **tx).await.map(|_| ())
        .map_err(|error| sql_diagnostic(database, stage, &error))
}

async fn column_exists(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, table: &str, column: &str,
) -> Result<bool, String> {
    query_scalar("SELECT EXISTS(SELECT 1 FROM information_schema.columns
        WHERE table_schema='public' AND table_name::text=$1 AND column_name::text=$2)")
        .bind(table).bind(column).fetch_one(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "inspect legacy Document archive source columns", &error))
}

async fn marked(tx: &mut Transaction<'_, Postgres>, database: &Settings) -> Result<bool, String> {
    query_scalar::<_, bool>("SELECT backed_up FROM galaris_migration.document_independence_manifest")
        .fetch_optional(&mut **tx).await.map(|value| value.unwrap_or(false))
        .map_err(|error| sql_diagnostic(database, "read Document independence archive marker", &error))
}

pub(crate) async fn archive_verified(tx: &mut Transaction<'_, Postgres>, database: &Settings) -> Result<bool, String> {
    if !relation_exists(tx, database, MANIFEST).await? || !marked(tx, database).await? {
        return Ok(false);
    }
    query_scalar(&format!(
        "SELECT NOT (EXISTS(SELECT 1 FROM {ARCHIVE}
            WHERE digest<>encode(sha256(convert_to(snapshot::text,'UTF8')),'hex'))
         OR EXISTS(SELECT 1 FROM {MANIFEST} m CROSS JOIN LATERAL jsonb_each_text(m.counts) expected
            WHERE expected.value::bigint <> (SELECT count(*) FROM {ARCHIVE} a WHERE a.source=expected.key)))",
    )).fetch_one(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "verify Document independence archive digests and manifest counts", &error))
}

async fn capture_and_verify(tx: &mut Transaction<'_, Postgres>, database: &Settings) -> Result<(), String> {
    for sql in [
        "CREATE SCHEMA IF NOT EXISTS galaris_migration",
        "CREATE TABLE IF NOT EXISTS galaris_migration.document_independence_rows (
            source text NOT NULL, identity uuid NOT NULL, snapshot jsonb NOT NULL,
            digest text NOT NULL, PRIMARY KEY(source,identity)
         )",
        "CREATE TABLE IF NOT EXISTS galaris_migration.document_independence_manifest (
            singleton boolean PRIMARY KEY DEFAULT true CHECK(singleton), backed_up boolean NOT NULL DEFAULT false,
            transferred boolean NOT NULL DEFAULT false, counts jsonb NOT NULL DEFAULT '{}'
         )",
        "INSERT INTO galaris_migration.document_independence_manifest(singleton) VALUES(true) ON CONFLICT DO NOTHING",
    ] {
        execute(tx, database, "initialize Document independence archive", sql).await?;
    }
    if marked(tx, database).await? {
        return if archive_verified(tx, database).await? { Ok(()) } else { Err(INTEGRITY.into()) };
    }

    // Lock every existing source in the established order before the first
    // snapshot. An optional origin column is historical evidence as well.
    let mut existing = Vec::new();
    for &table in SOURCES {
        if relation_exists(tx, database, &format!("public.{table}")).await? {
            execute(tx, database, "lock Document independence archive sources",
                    &format!("LOCK TABLE public.{table} IN SHARE MODE")).await?;
            existing.push(table);
        }
    }
    let has_origins = column_exists(tx, database, "dataset_revisions", "source_revision_id").await?;
    if has_origins {
        execute(tx, database, "lock legacy Dataset revision origins",
            "LOCK TABLE public.dataset_revisions IN SHARE MODE").await?;
    }
    for table in existing {
        copy_rows(tx, database, table).await?;
    }
    if column_exists(tx, database, "memory_items", "share_id").await? {
        execute(tx, database, "preserve legacy Memory policy pointers",
            "INSERT INTO galaris_migration.document_independence_rows(source,identity,snapshot,digest)
             SELECT 'memory_policies',id,jsonb_build_object('share_id',share_id),
                encode(sha256(convert_to(jsonb_build_object('share_id',share_id)::text,'UTF8')),'hex')
             FROM public.memory_items ON CONFLICT DO NOTHING").await?;
    }
    if has_origins {
        execute(tx, database, "preserve legacy Dataset revision origins",
            "INSERT INTO galaris_migration.document_independence_rows(source,identity,snapshot,digest)
             SELECT 'dataset_revision_origins',id,jsonb_build_object('source_revision_id',source_revision_id),
                encode(sha256(convert_to(jsonb_build_object('source_revision_id',source_revision_id)::text,'UTF8')),'hex')
             FROM public.dataset_revisions WHERE source_revision_id IS NOT NULL ON CONFLICT DO NOTHING").await?;
    }
    execute(tx, database, "record Document independence archive counts",
        "UPDATE galaris_migration.document_independence_manifest SET backed_up=true, counts=(
            SELECT coalesce(jsonb_object_agg(source,total),'{}') FROM (
                SELECT source,count(*) total FROM galaris_migration.document_independence_rows GROUP BY source) counts)").await?;
    if !archive_verified(tx, database).await? {
        return Err(INTEGRITY.into());
    }

    // Normalization is intentionally in the same transaction as the verified
    // archive, preserving original policies, grants and JSON snapshots.
    if relation_exists(tx, database, "public.share_configs").await? {
        if column_exists(tx, database, "memory_items", "share_kind").await? {
            execute(tx, database, "normalize retired Memory owner policy kind",
                "UPDATE public.memory_items SET share_kind='document' WHERE share_kind='memory'").await?;
        }
        execute(tx, database, "normalize retired shared policy kind",
            "UPDATE public.share_configs SET resource_kind='document' WHERE resource_kind='memory'").await?;
    }
    Ok(())
}

async fn copy_rows(tx: &mut Transaction<'_, Postgres>, database: &Settings, table: &str) -> Result<(), String> {
    // All interpolated identifiers are from the fixed source catalogue.
    let filter = if table == "memory_automation_jobs" { " WHERE kind='goal_folder_reconcile'" } else { "" };
    let identity = if matches!(table, "memory_item_grants" | "document_user_grants" | "document_team_grants") {
        "md5($1::text || ':' || id::text)::uuid"
    } else { "id" };
    query(&format!(
        "INSERT INTO {ARCHIVE}(source,identity,snapshot,digest)
         SELECT $1,{identity},to_jsonb(r),encode(sha256(convert_to(to_jsonb(r)::text,'UTF8')),'hex')
         FROM public.{table} r{filter} ON CONFLICT DO NOTHING",
    )).bind(table).execute(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "archive legacy Document independence rows", &error))?;
    let matched = query_scalar::<_, bool>(&format!(
        "SELECT (SELECT count(*) FROM public.{table}{filter}) = (SELECT count(*) FROM {ARCHIVE} WHERE source=$1)",
    )).bind(table).fetch_one(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "verify Document independence source counts", &error))?;
    if !matched {
        return Err(format!("Incomplete document preservation for {table}"));
    }
    Ok(())
}
