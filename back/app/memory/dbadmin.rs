//! Retain append retry evidence before removing the legacy revision reason.

use galaris_database::{Postgres, Settings, Transaction, query, query_scalar};
use galaris_dbadmin::native_action::{ActionSpec, Catalogue, NativeAction, Trigger, sql_diagnostic};

struct DocumentAppendMarker;

impl NativeAction for DocumentAppendMarker {
    fn spec(&self) -> ActionSpec {
        ActionSpec {
            key: "app.memory.document_append_marker",
            phase: "after_expand",
            checksum: "preserve-legacy-document-append-retries-v1",
            required: true,
            compatible_checksums: &[],
            requires_schema: &["memory_revisions.document_append"],
            when_any: &[Trigger::ColumnRemoved("memory_revisions.reason")],
        }
    }

    async fn satisfied(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        database: &Settings,
    ) -> Result<bool, String> {
        let legacy_column: bool = query_scalar(
            "SELECT EXISTS (
               SELECT 1 FROM information_schema.columns
               WHERE table_schema='public' AND table_name='memory_revisions' AND column_name='reason'
             )",
        )
        .fetch_one(&mut **tx)
        .await
        .map_err(|error| sql_diagnostic(database, "inspect the legacy Memory revision reason", &error))?;
        if !legacy_column {
            return Ok(true);
        }
        query_scalar(
            "SELECT NOT EXISTS (
               SELECT 1 FROM public.memory_revisions
               WHERE reason = 'Document content appended' AND document_append IS NOT TRUE
             )",
        )
        .fetch_one(&mut **tx)
        .await
        .map_err(|error| sql_diagnostic(database, "verify historical Document append markers", &error))
    }

    async fn apply(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        database: &Settings,
        _previously_completed: bool,
    ) -> Result<(), String> {
        query(
            "UPDATE public.memory_revisions SET document_append = true
             WHERE reason = 'Document content appended' AND document_append IS NOT TRUE",
        )
        .execute(&mut **tx)
        .await
        .map(|_| ())
        .map_err(|error| sql_diagnostic(database, "preserve historical Document append markers", &error))
    }
}

pub fn register(catalogue: &mut Catalogue) -> Result<(), String> {
    catalogue.register("app.memory", DocumentAppendMarker)?;
    catalogue.register("app.memory", crate::editorial_migration::EditorialHtml)?;
    catalogue.register("app.memory", crate::url_migration::UrlAssociations)?;
    crate::file_attributes_migration::register(catalogue)
}

pub fn register_reconcilers(catalogue: &mut galaris_dbadmin::native_data::Catalogue) -> Result<(), String> {
    use crate::source_projection_retention;
    crate::metadata_reconciliation::register(catalogue)?;
    crate::editorial_text::register(catalogue)?;
    crate::document_structure::register(catalogue)?;
    crate::catalogue_descriptions::register(catalogue)?;
    crate::semantic_reconciliation::register(catalogue)?;
    catalogue.register_reconciler(
        "app.memory", source_projection_retention::KEY,
        &["app.agent.initial_galaris", "app.llm.current_profile", "app.memory.temporal_timezone",
          "app.memory.goal_document_paths"],
        true, source_projection_retention::reconcile,
    )?;
    catalogue.register_reconciler(
        "app.memory", crate::agent_source_projection::KEY,
        &["app.agent.initial_galaris", source_projection_retention::KEY], true,
        crate::agent_source_projection::reconcile,
    )?;
    catalogue.register_reconciler(
        "app.memory", crate::goal_source_projection::KEY,
        &["app.agent.initial_galaris", "app.llm.current_profile", "app.memory.temporal_timezone",
          "app.memory.goal_document_paths", source_projection_retention::KEY, crate::agent_source_projection::KEY],
        true, crate::goal_source_projection::reconcile,
    )?;
    crate::contact_reconciliation::register(catalogue)
}
