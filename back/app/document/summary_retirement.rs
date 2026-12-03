//! Archive obsolete summary rows and recover missing current inline content.

use galaris_database::{Postgres, Settings, Transaction, query, query_scalar};
use galaris_dbadmin::native_action::{ActionSpec, NativeAction, Trigger, sql_diagnostic};

pub(crate) struct RetireHistory;

impl NativeAction for RetireHistory {
    fn spec(&self) -> ActionSpec {
        ActionSpec {
            key: "app.document.retire_summary_history",
            phase: "before_expand",
            checksum: "preserve-current-summary-before-retiring-history",
            required: true,
            compatible_checksums: &[],
            requires_schema: &[],
            when_any: &[Trigger::TableRemoved("document_summary_revisions")],
        }
    }

    async fn satisfied(
        &self, tx: &mut Transaction<'_, Postgres>, database: &Settings,
    ) -> Result<bool, String> {
        if !exists(tx, database, "public.document_summary_revisions").await? {
            return Ok(true);
        }
        if !archive_complete(tx, database).await? {
            return Ok(false);
        }
        query_scalar(
            "SELECT NOT EXISTS(SELECT 1 FROM public.documents d
             JOIN public.document_summary_revisions r ON r.resource_id=d.summary_resource_id
             WHERE d.summary_provider_code='native' AND d.summary_content IS NULL
               AND r.provider_code='native' AND r.content IS NOT NULL)",
        ).fetch_one(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "verify current inline Document summaries", &error))
    }

    async fn apply(
        &self, tx: &mut Transaction<'_, Postgres>, database: &Settings, _previously_completed: bool,
    ) -> Result<(), String> {
        if !exists(tx, database, "public.document_summary_revisions").await? {
            return Ok(());
        }
        for (stage, statement) in [
            ("lock legacy Document summary history", "LOCK TABLE public.document_summary_revisions IN SHARE MODE"),
            ("create Document migration schema", "CREATE SCHEMA IF NOT EXISTS galaris_migration"),
            ("create legacy Document summary archive",
             "CREATE TABLE IF NOT EXISTS galaris_migration.document_summary_history_sources (
                identity uuid PRIMARY KEY, snapshot jsonb NOT NULL, digest text NOT NULL
              )"),
            ("archive legacy Document summary history",
             "INSERT INTO galaris_migration.document_summary_history_sources
              SELECT id,to_jsonb(r),encode(sha256(convert_to(to_jsonb(r)::text,'UTF8')),'hex')
              FROM public.document_summary_revisions r ON CONFLICT DO NOTHING"),
        ] {
            query(statement).execute(&mut **tx).await
                .map_err(|error| sql_diagnostic(database, stage, &error))?;
        }
        if !archive_complete(tx, database).await? {
            return Err("Historical summary source changed or its archive is damaged; retirement refused".into());
        }
        query(
            "UPDATE public.documents d SET summary_content=r.content
             FROM public.document_summary_revisions r
             WHERE d.summary_provider_code='native' AND d.summary_content IS NULL
               AND r.provider_code='native' AND r.resource_id=d.summary_resource_id
               AND r.content IS NOT NULL",
        ).execute(&mut **tx).await.map(|_| ())
            .map_err(|error| sql_diagnostic(database, "restore current inline Document summaries", &error))
    }
}

async fn exists(tx: &mut Transaction<'_, Postgres>, database: &Settings, relation: &str) -> Result<bool, String> {
    query_scalar("SELECT to_regclass($1) IS NOT NULL")
        .bind(relation).fetch_one(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "inspect legacy Document summary relations", &error))
}

async fn archive_complete(tx: &mut Transaction<'_, Postgres>, database: &Settings) -> Result<bool, String> {
    if !exists(tx, database, "galaris_migration.document_summary_history_sources").await? {
        return Ok(false);
    }
    query_scalar(
        "SELECT NOT (EXISTS(SELECT 1 FROM galaris_migration.document_summary_history_sources
            WHERE digest<>encode(sha256(convert_to(snapshot::text,'UTF8')),'hex')) OR EXISTS(
            SELECT 1 FROM public.document_summary_revisions r
            LEFT JOIN galaris_migration.document_summary_history_sources a ON a.identity=r.id
            WHERE a.identity IS NULL OR a.snapshot IS DISTINCT FROM to_jsonb(r)))",
    ).fetch_one(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "verify legacy Document summary archive", &error))
}
