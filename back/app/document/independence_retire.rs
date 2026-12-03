//! Retire Memory-owned history and ACLs only after the Document transfer is proven.

use galaris_database::{Postgres, Settings, Transaction, query, query_scalar};
use galaris_dbadmin::native_action::{ActionSpec, NativeAction, sql_diagnostic};

use super::{INDEPENDENCE, independence_verification::transfer_verified, relation_exists};

const ARCHIVE: &str = "galaris_migration.document_independence_rows";
const MANIFEST: &str = "galaris_migration.document_independence_manifest";
const HISTORY: &[(&str, &str)] = &[
    ("memory_revisions", "retire duplicate Memory revisions after Document transfer"),
    ("memory_sources", "retire duplicate Memory provenance after Document transfer"),
];
const OBSOLETE_POLICIES: &str = "cfg.id IN (
    SELECT (snapshot->>'share_id')::uuid FROM galaris_migration.document_independence_rows WHERE source='memory_policies')
    AND NOT EXISTS(SELECT 1 FROM public.documents WHERE share_id=cfg.id)
    AND NOT EXISTS(SELECT 1 FROM public.document_tags WHERE share_id=cfg.id)
    AND NOT EXISTS(SELECT 1 FROM public.datasets WHERE share_id=cfg.id)
    AND NOT EXISTS(SELECT 1 FROM public.process_definitions WHERE share_id=cfg.id)";
const LEGACY_JOBS: &str = "kind='goal_folder_reconcile'";
const ARCHIVED_JOB: &str = "a.source='memory_automation_jobs'";
const TARGET_JOB: &str = "target.id=a.identity AND target.kind=a.snapshot->>'kind'
    AND target.idempotency_key=a.snapshot->>'idempotency_key' AND target.payload=a.snapshot->'payload'";
const SOURCE_JOB: &str = "a.identity=job.id AND job.kind=a.snapshot->>'kind'
    AND NOT EXISTS(SELECT 1 FROM jsonb_each(to_jsonb(job)) field
        WHERE a.snapshot ? field.key AND a.snapshot->field.key IS DISTINCT FROM field.value)";

pub(super) struct RetirePolicies;

impl NativeAction for RetirePolicies {
    fn spec(&self) -> ActionSpec {
        ActionSpec {
            key: "app.document.independence_retire_policies", phase: "after_contract",
            checksum: "autonomous-document-resources-and-owned-shared-summaries-v1",
            compatible_checksums: &[], required: true,
            requires_schema: &[], when_any: INDEPENDENCE,
        }
    }

    async fn satisfied(&self, tx: &mut Transaction<'_, Postgres>, database: &Settings) -> Result<bool, String> {
        let archive = relation_exists(tx, database, ARCHIVE).await?;
        let policy = if archive { format!(" OR EXISTS(SELECT 1 FROM public.share_configs cfg WHERE {OBSOLETE_POLICIES})") }
            else { String::new() };
        flag(tx, database, "verify obsolete Memory history and policies were retired", &format!(
            "SELECT NOT (EXISTS(SELECT 1 FROM public.memory_revisions WHERE item_id IN (SELECT id FROM public.documents))
             OR EXISTS(SELECT 1 FROM public.memory_sources WHERE item_id IN (SELECT id FROM public.documents))
             OR EXISTS(SELECT 1 FROM public.memory_automation_jobs WHERE {LEGACY_JOBS}){policy})",
        )).await
    }

    async fn apply(
        &self, tx: &mut Transaction<'_, Postgres>, database: &Settings, _previously_completed: bool,
    ) -> Result<(), String> {
        if !relation_exists(tx, database, MANIFEST).await? || !relation_exists(tx, database, ARCHIVE).await? {
            return Err("Document state must be verified before retiring its former Memory rows".into());
        }
        // Share the transfer's marker-first lock order. Freeze the evidence
        // and the live rows together so the checked witnesses also authorize
        // the actual DELETEs. Retained canonical references use restrictive FKs.
        let transferred = query_scalar::<_, bool>(&format!("SELECT transferred FROM {MANIFEST} FOR UPDATE"))
            .fetch_optional(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "lock the Document transfer marker before retirement", &error))?;
        if transferred != Some(true) {
            return Err("Document state must be verified before retiring its former Memory rows".into());
        }
        run(tx, database, "lock the Document independence archive before retirement",
            &format!("LOCK TABLE {ARCHIVE} IN SHARE MODE")).await?;
        run(tx, database, "freeze Document retirement sources and witnesses",
            "LOCK TABLE public.memory_items, public.documents, public.memory_urls, public.document_urls,
                        public.memory_revisions, public.document_revisions, public.memory_sources, public.document_sources,
                        public.document_tags, public.share_configs, public.dataset_revisions,
                        public.document_automation_jobs, public.memory_automation_jobs IN SHARE ROW EXCLUSIVE MODE").await?;
        // The native action command does not prove that Atlas has contracted
        // the schema merely because the caller supplies the after_contract phase.
        let legacy_links = flag(tx, database, "verify old Memory policy and history links were contracted",
            "SELECT EXISTS(SELECT 1 FROM pg_catalog.pg_attribute
                WHERE attrelid='public.memory_items'::regclass AND NOT attisdropped AND attnum>0
                  AND attname IN ('share_id','share_kind'))
             OR EXISTS(SELECT 1 FROM pg_catalog.pg_constraint
                WHERE contype='f' AND confrelid IN ('public.memory_revisions'::regclass,'public.memory_sources'::regclass)
                  AND conrelid IN ('public.document_revisions'::regclass,'public.document_sources'::regclass,
                                   'public.dataset_revisions'::regclass))",
        ).await?;
        if legacy_links {
            return Err("Document retirement requires contraction of the former Memory policy and history links".into());
        }
        if !transfer_verified(tx, database).await? {
            return Err("Document state must be verified before retiring its former Memory rows".into());
        }
        for &(table, _) in HISTORY {
            let added_or_changed = query_scalar::<_, bool>(&format!(
                "SELECT EXISTS(SELECT 1 FROM public.{table} legacy JOIN public.documents d ON d.id=legacy.item_id
                 WHERE NOT EXISTS (SELECT 1 FROM {ARCHIVE} a WHERE source=$1 AND a.identity=legacy.id
                   AND a.snapshot->>'item_id'=legacy.item_id::text
                   AND NOT EXISTS (SELECT 1 FROM jsonb_each(to_jsonb(legacy)) field
                     WHERE a.snapshot ? field.key AND a.snapshot->field.key IS DISTINCT FROM field.value)))",
            )).bind(table).fetch_one(&mut **tx).await
                .map_err(|error| sql_diagnostic(database, "verify retired Memory history still matches the archive", &error))?;
            if added_or_changed {
                return Err("Document Memory history changed after archival; former Memory rows were retained".into());
            }
        }
        let missing = flag(tx, database, "verify retired Document automation jobs were preserved", &format!(
            "SELECT EXISTS(SELECT 1 FROM {ARCHIVE} a
              LEFT JOIN public.document_automation_jobs target ON {TARGET_JOB}
              WHERE {ARCHIVED_JOB} AND target.id IS NULL)
             OR EXISTS(SELECT 1 FROM public.memory_automation_jobs job
              LEFT JOIN {ARCHIVE} a ON {ARCHIVED_JOB} AND {SOURCE_JOB}
              LEFT JOIN public.document_automation_jobs target ON {TARGET_JOB}
              WHERE job.{LEGACY_JOBS} AND (a.identity IS NULL OR target.id IS NULL))",
        )).await?;
        if missing {
            return Err("Document automation jobs were not preserved".into());
        }
        // The source identity FK was retained through expansion. Only after
        // Atlas contracts it can the old history be removed independently.
        for &(table, stage) in HISTORY {
            query(&format!(
                "DELETE FROM public.{table} legacy WHERE item_id IN (SELECT id FROM public.documents)
                 AND EXISTS(SELECT 1 FROM {ARCHIVE} WHERE source=$1 AND identity=legacy.id)",
            )).bind(table).execute(&mut **tx).await
                .map_err(|error| sql_diagnostic(database, stage, &error))?;
        }
        run(tx, database, "retire transferred Memory automation jobs", &format!(
            "DELETE FROM public.memory_automation_jobs job WHERE {LEGACY_JOBS}
             AND EXISTS (SELECT 1 FROM {ARCHIVE} a JOIN public.document_automation_jobs target ON {TARGET_JOB}
              WHERE {ARCHIVED_JOB} AND {SOURCE_JOB})",
        )).await?;
        run(tx, database, "retire unreferenced policies owned by former Memory",
            &format!("DELETE FROM public.share_configs cfg WHERE {OBSOLETE_POLICIES}")).await?;
        // A failed postcondition must roll back destructive effects instead
        // of recording a deferred receipt with partially retired sources.
        if !self.satisfied(tx, database).await? {
            return Err("Document retirement could not finish; former Memory rows were retained".into());
        }
        Ok(())
    }
}

async fn run(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, stage: &str, sql: &str,
) -> Result<(), String> {
    query(sql).execute(&mut **tx).await.map(|_| ())
        .map_err(|error| sql_diagnostic(database, stage, &error))
}

async fn flag(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, stage: &str, sql: &str,
) -> Result<bool, String> {
    query_scalar(sql).fetch_one(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, stage, &error))
}
