//! Prove the finished Document transfer before closing its historical obligation.

use galaris_database::{Postgres, Settings, Transaction, query_scalar};
use galaris_dbadmin::native_action::{ActionSpec, NativeAction, sql_diagnostic};

use super::{INDEPENDENCE, independence_backup::archive_verified};

pub(super) const ARCHIVE: &str = "galaris_migration.document_independence_rows";
pub(super) const DOCUMENT_SOURCE: &str = "(m.snapshot->>'node_kind'='document' OR (
    m.snapshot->>'node_kind'='memory' AND NOT coalesce((m.snapshot->>'source_managed')::boolean,false)
    AND (coalesce(m.snapshot->>'visibility','private')<>'private'
        OR coalesce((m.snapshot->>'global_access')::integer,0)>0
        OR coalesce((m.snapshot->>'group_access')::integer,0)>0
        OR EXISTS(SELECT 1 FROM galaris_migration.document_independence_rows cfg WHERE cfg.source='share_configs'
            AND cfg.identity=(m.snapshot->>'share_id')::uuid AND (
                coalesce((cfg.snapshot->>'global_access')::integer,0)>0
                OR coalesce((cfg.snapshot->>'group_access')::integer,0)>0
                OR EXISTS(SELECT 1 FROM galaris_migration.document_independence_rows grant_row WHERE grant_row.source='share_grants'
                    AND grant_row.snapshot->>'share_id'=cfg.identity::text)))
        OR EXISTS(SELECT 1 FROM galaris_migration.document_independence_rows grant_row WHERE
            grant_row.source IN ('memory_item_grants','document_user_grants','document_team_grants')
            AND grant_row.snapshot->>'item_id'=m.identity::text))))";

pub(super) struct HistoricalSplit;

impl NativeAction for HistoricalSplit {
    fn spec(&self) -> ActionSpec {
        ActionSpec {
            key: "app.memory.document_split",
            phase: "after_expand",
            checksum: "autonomous-documents-preserve-historical-split-obligations-v1",
            compatible_checksums: &[
                "documents-from-verified-immutable-archive-v1", "separate-documents-preserve-resource-identities-and-history",
            ],
            required: true,
            requires_schema: &[],
            when_any: INDEPENDENCE,
        }
    }

    async fn satisfied(
        &self, tx: &mut Transaction<'_, Postgres>, database: &Settings,
    ) -> Result<bool, String> {
        transfer_verified(tx, database).await
    }

    async fn fresh_satisfied(
        &self, tx: &mut Transaction<'_, Postgres>, database: &Settings,
    ) -> Result<bool, String> {
        // Fresh installations trigger the former split because Atlas adds
        // the Document tables. The coordinator admits this check only under
        // a durable fresh installation receipt. Still verify the empty archive.
        if !archive_verified(tx, database).await? {
            return Ok(false);
        }
        flag(tx, database, "verify no historical Document sources need transferring",
            "SELECT NOT (EXISTS(SELECT 1 FROM galaris_migration.document_independence_rows)
                OR EXISTS(SELECT 1 FROM public.documents)
                OR EXISTS(SELECT 1 FROM public.document_tags)
                OR EXISTS(SELECT 1 FROM public.memory_items)
                OR EXISTS(SELECT 1 FROM public.memory_automation_jobs WHERE kind='goal_folder_reconcile'))",
        ).await
    }

    async fn apply(
        &self, tx: &mut Transaction<'_, Postgres>, database: &Settings, _previously_completed: bool,
    ) -> Result<(), String> {
        if !transfer_verified(tx, database).await? {
            return Err("The canonical Document transfer must complete before retiring the historical split action".into());
        }
        Ok(())
    }
}

async fn flag(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, stage: &str, statement: &str,
) -> Result<bool, String> {
    query_scalar(statement).fetch_one(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, stage, &error))
}

/// A pending compatibility receipt alone cannot establish that the current
/// Document state is ready. This does not execute or repair any transfer.
pub(crate) async fn transfer_verified(tx: &mut Transaction<'_, Postgres>, database: &Settings) -> Result<bool, String> {
    if !archive_verified(tx, database).await? {
        return Ok(false);
    }
    let transferred = query_scalar::<_, bool>("SELECT transferred FROM galaris_migration.document_independence_manifest")
        .fetch_optional(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "verify completed Document transfer marker", &error))?;
    if transferred != Some(true) {
        return Ok(false);
    }
    for (stage, statement) in [
        ("verify canonical Document owners, revisions and folder policies", "SELECT EXISTS(SELECT 1 FROM public.documents WHERE
            num_nonnulls(owner_agent_id,owner_user_id)<>1 OR lock_version IS NULL OR keywords IS NULL OR metadata IS NULL)
            OR EXISTS(SELECT 1 FROM public.document_revisions WHERE provider_code IS NULL OR resource_id IS NULL
                OR content_hash IS NULL OR media_type IS NULL OR created_at IS NULL)
            OR EXISTS(SELECT 1 FROM public.document_tags WHERE share_id IS NULL OR share_kind<>'document')"),
        ("verify current Document locations", "SELECT EXISTS(SELECT 1 FROM public.memory_urls source
            JOIN public.documents d ON d.id=source.memory_node_id
            LEFT JOIN public.document_urls target ON target.document_id=d.id AND target.url=source.url
            WHERE target.id IS NULL)"),
        ("verify archived Document location identity", "SELECT EXISTS(SELECT 1 FROM galaris_migration.document_independence_rows a
            JOIN public.documents d ON d.id=(a.snapshot->>'memory_node_id')::uuid
            LEFT JOIN public.document_urls target ON target.id=a.identity
            WHERE a.source='memory_urls' AND (target.id IS NULL OR target.document_id<>d.id
                OR target.url IS DISTINCT FROM a.snapshot->>'url'))"),
    ] {
        if flag(tx, database, stage, statement).await? {
            return Ok(false);
        }
    }
    if flag(tx, database, "verify all archived shared documentary nodes are transferred", &format!(
        "SELECT EXISTS(SELECT 1 FROM {ARCHIVE} m LEFT JOIN public.documents d ON d.id=m.identity
         WHERE m.source='memory_items' AND {DOCUMENT_SOURCE} AND d.id IS NULL)",
    )).await? {
        return Ok(false);
    }
    if flag(tx, database, "verify original Dataset revision links",
        "SELECT EXISTS(SELECT 1 FROM galaris_migration.document_independence_rows a
         LEFT JOIN public.dataset_revisions target ON target.id=a.identity
         WHERE a.source='dataset_revision_origins' AND (target.id IS NULL OR
            target.document_source_revision_id IS DISTINCT FROM (a.snapshot->>'source_revision_id')::uuid))",
    ).await? {
        return Ok(false);
    }
    for (source, table) in [("memory_revisions", "document_revisions"), ("memory_sources", "document_sources")] {
        // The variables are closed domain-owned relation names. Archive row
        // values are bound; the source's `item_id` field never changes.
        let mismatch = query_scalar::<_, bool>(&format!(
            "SELECT EXISTS(SELECT 1 FROM {ARCHIVE} a JOIN public.documents d ON d.id=(a.snapshot->>'item_id')::uuid
             LEFT JOIN public.{table} target ON target.id=a.identity
             WHERE a.source=$1 AND (target.id IS NULL OR target.document_id<>d.id
                OR to_jsonb(target)->>'resource_id' IS DISTINCT FROM a.snapshot->>'resource_id'
                OR to_jsonb(target)->>'content_hash' IS DISTINCT FROM a.snapshot->>'content_hash'))",
        )).bind(source).fetch_one(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "verify Document revision and source identities", &error))?;
        if mismatch {
            return Ok(false);
        }
    }
    flag(tx, database, "verify retained original Document bodies", &format!(
        "SELECT NOT EXISTS(SELECT 1 FROM {ARCHIVE} a LEFT JOIN public.documents d ON d.id=a.identity
         WHERE a.source='documents' AND (d.id IS NULL OR d.revision < (a.snapshot->>'revision')::integer
            OR (d.revision = (a.snapshot->>'revision')::integer AND (
                d.resource_id IS DISTINCT FROM a.snapshot->>'resource_id'
                OR d.content_hash IS DISTINCT FROM a.snapshot->>'content_hash'))))",
    )).await
}
