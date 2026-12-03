//! Historical format and capability transfers owned by Documents.

use galaris_database::{Postgres, Settings, Transaction, query, query_scalar};
use galaris_dbadmin::native_action::{ActionSpec, Catalogue, NativeAction, Trigger, sql_diagnostic};
use galaris_dbadmin::native_data;

#[path = "sharing_tool_policies.rs"]
mod sharing_tool_policies;
#[path = "document_backup.rs"]
mod document_backup;
#[path = "independence_backup.rs"]
pub(crate) mod independence_backup;
#[path = "independence_verification.rs"]
pub(crate) mod independence_verification;
#[path = "independence_retire.rs"]
mod independence_retire;
#[path = "independence_transfer.rs"]
mod independence_transfer;
#[path = "thumbnail_migration.rs"]
mod thumbnail_migration;
#[path = "data/legacy_transfer.rs"]
mod legacy_dataset_transfer;
#[path = "current_summaries.rs"]
mod current_summaries;
pub use current_summaries::{declarative_png_summary_format, register as register_current_summaries};
#[path = "dataset_summaries.rs"]
mod dataset_summaries;

pub(crate) async fn new_data_summary_pending(
    tx: &mut Transaction<'_, Postgres>, content: &str,
) -> Result<bool, galaris_database::Error> {
    dataset_summaries::new_summary_pending(tx, content).await
}

pub(super) fn editorial_space(character: char) -> bool {
    dataset_summaries::python_space(character)
}

pub(super) async fn text_summary_pending(
    tx: &mut Transaction<'_, Postgres>,
    text: &str,
    present: bool,
    generated: bool,
    baseline: Option<&str>,
) -> Result<bool, galaris_database::Error> {
    let collapsed = text.split(editorial_space).filter(|word| !word.is_empty())
        .collect::<Vec<_>>().join(" ");
    let thresholds = dataset_summaries::live_thresholds(tx).await?;
    Ok(dataset_summaries::needs_summary(&collapsed, present, generated, baseline, &thresholds))
}

const CAPABILITY_REVISION: &str = "preserve-equivalent-document-role-capabilities-v1";
const CAPABILITY_ARCHIVE: &str = "galaris_migration.document_role_capabilities";
const LEGACY_FORMAT: &str =
    "CASE document_type WHEN 'html' THEN 'text' WHEN 'form' THEN 'text' WHEN 'dataset' THEN 'data' ELSE document_type END";

const INDEPENDENCE: &[Trigger] = &[
    Trigger::ColumnRemoved("memory_items.share_id"),
    Trigger::TableAdded("documents"),
    Trigger::ColumnAdded("documents.owner_agent_id"),
    Trigger::TableAdded("document_urls"),
];

enum Source {
    FormatColumn,
    PreserveRoleCapabilities,
    RestoreRoleCapabilities,
    RetireGoalFiling,
}

impl NativeAction for Source {
    fn spec(&self) -> ActionSpec {
        let (key, phase, checksum, requires_schema, when_any) = match self {
            Self::FormatColumn => (
                "app.document.format_column", "after_expand", "document-format-from-original-column-v1",
                &["documents.document_format"][..],
                &[Trigger::ColumnRemoved("documents.document_type")][..],
            ),
            Self::PreserveRoleCapabilities => (
                "app.document.role_capabilities_preserve", "before_expand", CAPABILITY_REVISION, &[][..],
                INDEPENDENCE,
            ),
            Self::RestoreRoleCapabilities => (
                "app.document.role_capabilities_restore", "after_dataset", CAPABILITY_REVISION,
                &["roles", "privileges", "role_privileges"][..],
                INDEPENDENCE,
            ),
            Self::RetireGoalFiling => (
                "app.document.retire_goal_filing", "after_expand", "manual-classification-without-goal-folder-metadata-v1",
                &["document_automation_jobs", "documents.metadata"][..],
                &[Trigger::ColumnRemoved("document_tags.goal_id")][..],
            ),
        };
        ActionSpec { key, phase, checksum, required: true, compatible_checksums: &[], requires_schema, when_any }
    }

    async fn satisfied(
        &self, tx: &mut Transaction<'_, Postgres>, database: &Settings,
    ) -> Result<bool, String> {
        let check;
        let stage = match self {
            Self::FormatColumn => {
                if !legacy_format_exists(tx, database).await? {
                    return Ok(true);
                }
                check = format!(
                    "SELECT NOT EXISTS(SELECT 1 FROM public.documents WHERE document_format IS DISTINCT FROM {LEGACY_FORMAT})"
                );
                "verify Document format transfer"
            }
            Self::PreserveRoleCapabilities => return archive_exists(tx, database).await,
            Self::RestoreRoleCapabilities => {
                if !archive_exists(tx, database).await? {
                    return Ok(false);
                }
                check = format!(
                    "SELECT NOT EXISTS (
                       SELECT 1 FROM {CAPABILITY_ARCHIVE} old JOIN public.roles r ON r.id=old.role_id
                       LEFT JOIN public.privileges p ON p.code=old.code
                       LEFT JOIN public.role_privileges rp ON rp.role_id=old.role_id AND rp.privilege_id=p.id
                       WHERE rp.role_id IS NULL
                    )"
                );
                "verify restored Document role capabilities"
            }
            Self::RetireGoalFiling => {
                return query_scalar(
                    "SELECT NOT (EXISTS(SELECT 1 FROM public.document_automation_jobs
                                 WHERE kind = 'goal_folder_reconcile' AND status IN ('pending', 'running'))
                              OR EXISTS(SELECT 1 FROM public.documents
                                 WHERE metadata->>'goal_document_kind' IN ('description','tracking')
                                   AND metadata ? 'document_path'))",
                ).fetch_one(&mut **tx).await
                    .map_err(|error| sql_diagnostic(database, "verify automatic goal filing is retired", &error));
            }
        };
        query_scalar(&check).fetch_one(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, stage, &error))
    }

    async fn apply(
        &self, tx: &mut Transaction<'_, Postgres>, database: &Settings, _previously_completed: bool,
    ) -> Result<(), String> {
        let (statement, stage) = match self {
            Self::FormatColumn => {
                if !legacy_format_exists(tx, database).await? {
                    return Ok(());
                }
                (format!(
                    "UPDATE public.documents SET document_format = {LEGACY_FORMAT}
                     WHERE document_format IS DISTINCT FROM {LEGACY_FORMAT}"
                ), "transfer Document formats")
            }
            Self::PreserveRoleCapabilities => {
                query("CREATE SCHEMA IF NOT EXISTS galaris_migration")
                    .execute(&mut **tx).await
                    .map_err(|error| sql_diagnostic(database, "create Document migration schema", &error))?;
                query(&format!(
                    "CREATE TABLE IF NOT EXISTS {CAPABILITY_ARCHIVE} (
                        role_id integer NOT NULL, code text NOT NULL, PRIMARY KEY(role_id, code)
                     )"
                )).execute(&mut **tx).await
                    .map_err(|error| sql_diagnostic(database, "create Document capability archive", &error))?;
                if !relation_exists(tx, database, "public.role_privileges").await? {
                    return Ok(());
                }
                (format!(
                    "INSERT INTO {CAPABILITY_ARCHIVE}(role_id,code)
                     SELECT rp.role_id,replace(p.code,'MEMORY_','DOCUMENT_')
                     FROM public.role_privileges rp JOIN public.privileges p ON p.id=rp.privilege_id
                     WHERE p.code IN ('MEMORY_ACCESS','MEMORY_EDIT','MEMORY_ADMIN','MEMORY_ASSIGN_ALL_USERS')
                     ON CONFLICT DO NOTHING"
                ), "archive legacy Document role capabilities")
            }
            Self::RestoreRoleCapabilities => (format!(
                "INSERT INTO public.role_privileges(role_id,privilege_id)
                 SELECT old.role_id,p.id FROM {CAPABILITY_ARCHIVE} old JOIN public.roles r ON r.id=old.role_id
                 JOIN public.privileges p ON p.code=old.code ON CONFLICT DO NOTHING"
            ), "restore Document role capabilities"),
            Self::RetireGoalFiling => {
                query("UPDATE public.document_automation_jobs SET status='success', locked_at=NULL, last_error=NULL
                       WHERE kind='goal_folder_reconcile' AND status IN ('pending','running')")
                    .execute(&mut **tx).await
                    .map_err(|error| sql_diagnostic(database, "settle retired goal filing jobs", &error))?;
                query("UPDATE public.documents SET metadata=metadata-'document_path'
                       WHERE metadata->>'goal_document_kind' IN ('description','tracking')
                         AND metadata ? 'document_path'")
                    .execute(&mut **tx).await
                    .map_err(|error| sql_diagnostic(database, "remove obsolete automatic goal paths", &error))?;
                return Ok(());
            }
        };
        query(&statement).execute(&mut **tx).await.map(|_| ())
            .map_err(|error| sql_diagnostic(database, stage, &error))
    }
}

pub(crate) async fn relation_exists(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, relation: &str,
) -> Result<bool, String> {
    query_scalar("SELECT pg_catalog.to_regclass($1) IS NOT NULL")
        .bind(relation).fetch_one(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "inspect Document migration schema", &error))
}

async fn archive_exists(
    tx: &mut Transaction<'_, Postgres>, database: &Settings,
) -> Result<bool, String> {
    relation_exists(tx, database, CAPABILITY_ARCHIVE).await
}

async fn legacy_format_exists(
    tx: &mut Transaction<'_, Postgres>, database: &Settings,
) -> Result<bool, String> {
    query_scalar(
        "SELECT EXISTS(SELECT 1 FROM information_schema.columns
         WHERE table_schema='public' AND table_name='documents' AND column_name='document_type')",
    ).fetch_one(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "inspect the legacy Document format column", &error))
}

pub fn register(catalogue: &mut Catalogue) -> Result<(), String> {
    catalogue.register("app.dataset.legacy_documents", legacy_dataset_transfer::LegacyDatasets)?;
    catalogue.register("app.document.formats", Source::FormatColumn)?;
    catalogue.register("app.document.role_capabilities", Source::PreserveRoleCapabilities)?;
    catalogue.register("app.document.role_capabilities", Source::RestoreRoleCapabilities)?;
    catalogue.register("app.document.goal_filing", Source::RetireGoalFiling)?;
    catalogue.register("app.document.summary_retirement", crate::summary_retirement::RetireHistory)?;
    catalogue.register("app.document.typed_sources", crate::typed_sources::TypedSources)?;
    catalogue.register("app.document.typed_documents", crate::typed_transfer::TypedDocuments)?;
    catalogue.register("app.document.typed_role_capabilities", crate::typed_sources::TypedRoleCapabilities)?;
    catalogue.register("app.document.sharing_tool_policies", sharing_tool_policies::SharingToolPolicies)?;
    catalogue.register("app.document.independence_prepare", independence_backup::Preparation::Preserve)?;
    catalogue.register("app.document.independence_prepare", independence_backup::Preparation::NullableMemoryPolicy)?;
    catalogue.register("app.document.independence_transfer", independence_transfer::Transfer)?;
    catalogue.register("app.document.independence_retire", independence_retire::RetirePolicies)?;
    catalogue.register("app.document.historical_split_archive", document_backup::SplitArchive)?;
    catalogue.register("app.document.historical_split", independence_verification::HistoricalSplit)?;
    catalogue.register("app.document.thumbnails", thumbnail_migration::ThumbnailPointer)
}

pub fn register_reconcilers(catalogue: &mut native_data::Catalogue) -> Result<(), String> {
    const GROUP: &str = "app.document.sharing";
    const INHERITANCE: &str = "app.document.sharing_inheritance";
    const ACCESS_DEPENDENCIES: &[&str] = &[INHERITANCE];
    dataset_summaries::register(catalogue)?;
    catalogue.register_reconciler(GROUP, INHERITANCE, &[], true, async |ctx| {
        crate::sharing_inheritance::reconcile(ctx.database).await.map(|_| ())
    })?;
    catalogue.register_reconciler(GROUP, "app.document.effective_access", ACCESS_DEPENDENCIES, true, async |ctx| {
        crate::effective_sharing::reconcile(ctx.database).await
    })?;
    // Keep the historical Memory key for the document-owned implementation.
    catalogue.register_reconciler(
        "app.document.goal_tracking", "app.memory.goal_document_paths", &[], true,
        reconcile_goal_tracking_titles,
    )
}

async fn reconcile_goal_tracking_titles(ctx: native_data::ReconcileContext<'_>) -> Result<(), String> {
    let database = ctx.database;
    let mut connection = database.connect_for_write("galaris-dbadmin-goal-tracking").await?;
    // Goal updates lock the Goal before publishing the Document. Lock the
    // same source rows before using their titles and leave current rows alone.
    query(
        "WITH tracked AS MATERIALIZED (
            SELECT d.id, g.id::text AS goal_id, g.agent_id, (g.title || ' — Suivi') AS title
            FROM public.goals g JOIN public.documents d ON d.id = g.tracking_document_id
            WHERE g.deleted_at IS NULL AND d.deleted_at IS NULL
              AND d.owner_agent_id=g.agent_id AND d.owner_user_id IS NULL AND d.deletion_protected
              AND d.metadata->>'goal_document_kind'='tracking' AND d.metadata->>'goal_id'=g.id::text
              AND d.title IS DISTINCT FROM (g.title || ' — Suivi')
            ORDER BY g.id FOR SHARE OF g
         )
         UPDATE public.documents AS d SET title = tracked.title, updated_at = pg_catalog.now()
         FROM tracked WHERE d.id = tracked.id AND d.deleted_at IS NULL
           AND d.owner_agent_id=tracked.agent_id AND d.owner_user_id IS NULL AND d.deletion_protected
           AND d.metadata->>'goal_document_kind'='tracking' AND d.metadata->>'goal_id'=tracked.goal_id
           AND d.title IS DISTINCT FROM tracked.title",
    ).execute(&mut connection).await
        .map(|_| ())
        .map_err(|error| sql_diagnostic(database, "repair the title of a Goal tracking document", &error))
}
