//! Move a whole compatible cohort of BPMN Documents in the Process transaction.

use std::io::{BufRead, Write};

use galaris_database::{Connection, Postgres, Row, Settings, Transaction, query, query_scalar};
use galaris_dbadmin::native_action::{ActionSpec, Catalogue, NativeAction, Trigger, sql_diagnostic};
use galaris_document::process_migration::{
    archive_exported_process_source, export_legacy_process_source, needs_compatibility_storage,
};
use galaris_runtime_protocol::{receive, send};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{bpmn_linear_compiler, legacy_document_format::rename_bpmn};

#[cfg(test)]
#[path = "legacy_definition_storage_tests.rs"]
mod tests;

const CANDIDATES: &str = "
    SELECT id, document_id::text, bpmn_xml IS NOT NULL AS owns_content, share_id::text
    FROM public.process_definitions
    WHERE code IS NOT NULL AND document_id IS NOT NULL ORDER BY id LIMIT 50 FOR UPDATE";

const ADOPT: &str = "UPDATE public.process_definitions SET bpmn_xml=$2, label=$3, revision=$4,
    lock_version=$5, agent_id=$6, owner_user_id=$7, archived=archived OR $8, document_id=NULL,
    updated_at=now() WHERE id=$1";

const KEY: &str = "app.process.native_definition_storage";
const CHECKSUM: &str = "process-owned-bpmn-and-history-v1";

#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    Compile { xml: String },
    Transfer { database: Settings },
}

#[derive(Clone, Copy)]
enum Transfer {
    Complete,
    RequiresHistoricalStorage,
    RequiresHistoricalCompiler,
}

async fn lock_cohort(tx: &mut Transaction<'_, Postgres>, database: &Settings) -> Result<(), String> {
    query("LOCK TABLE public.process_definitions IN SHARE ROW EXCLUSIVE MODE")
        .execute(&mut **tx)
        .await
        .map_err(|error| sql_diagnostic(database, "freeze legacy BPMN Process cohort", &error))?;
    Ok(())
}

async fn adopt(tx: &mut Transaction<'_, Postgres>, database: &Settings) -> Result<Transfer, String> {
    let stage = |action, cause| sql_diagnostic(database, action, &cause);
    lock_cohort(tx, database).await?;
    // Take the same owner-bound policy preparation as the legacy action, but
    // keep it inside this transaction, including any compatibility rollback.
    galaris_share::transfer_legacy_sharing(tx, database).await?;
    loop {
        let rows = query(CANDIDATES)
            .fetch_all(&mut **tx)
            .await
            .map_err(|error| stage("lock legacy BPMN Process definitions", error))?;
        if rows.is_empty() {
            return Ok(Transfer::Complete);
        }
        for row in rows {
            let (id, identity, share, existing): (i32, &str, Option<&str>, bool) = row
                .try_get("id")
                .and_then(|id| {
                    Ok((
                        id,
                        row.try_get("document_id")?,
                        row.try_get("share_id")?,
                        row.try_get("owns_content")?,
                    ))
                })
                .map_err(|error| stage("decode legacy BPMN Process bindings", error))?;
            if existing {
                return Err(
                    "Process already owns content; refusing to overwrite it with a legacy source"
                        .into(),
                );
            }
            let share = share.ok_or("Legacy BPMN Process has no bound sharing authority")?;
            let exported = match export_legacy_process_source(tx, database, identity).await {
                Ok(source) => source,
                Err(error) if needs_compatibility_storage(&error) => {
                    return Ok(Transfer::RequiresHistoricalStorage);
                }
                Err(error) => return Err(error),
            };
            let source = &exported.source;
            let transformed = rename_bpmn(&source.body.content)?;
            let content = transformed.as_deref().unwrap_or(&source.body.content);
            if bpmn_linear_compiler::compile(content).is_none() {
                // A valid but unfamiliar workflow and an invalid workflow
                // both belong to the full executable compiler. Roll back all
                // earlier writes before the original handler may decide.
                return Ok(Transfer::RequiresHistoricalCompiler);
            }
            let policy = query("UPDATE public.share_configs SET global_access=$2, group_access=$3, updated_at=now()
                   WHERE id=$1::text::uuid AND resource_kind='process'")
                .bind(share).bind(source.sharing.global_access).bind(source.sharing.group_access)
                .execute(&mut **tx).await
                .map_err(|error| stage("copy legacy BPMN Process sharing levels", error))?;
            if policy.rows_affected() != 1 {
                return Err("Legacy BPMN Process sharing authority is not bound".into());
            }
            for entry in &source.sharing.grants {
                query("INSERT INTO public.share_grants (id,share_id,agent_id,user_id,team_id,can_write)
                       VALUES (gen_random_uuid(),$1::text::uuid,$2,$3,$4,$5)")
                    .bind(share).bind(entry.agent_id).bind(entry.user_id).bind(entry.team_id).bind(entry.can_write)
                    .execute(&mut **tx).await
                    .map_err(|error| stage("copy a legacy BPMN Process direct grant", error))?;
            }
            for entry in &source.revisions {
                // The old migration preserves mature history, including
                // revisions no longer accepted by today's executable profile.
                let xml = rename_bpmn(&entry.body.content)?;
                query(
                    "INSERT INTO public.process_definition_revisions
                       (id,process_id,revision,bpmn_xml,author_agent_id,created_at)
                       VALUES ($1::text::uuid,$2,$3,$4,$5,$6::text::timestamptz)",
                )
                .bind(&entry.id)
                .bind(id)
                .bind(entry.revision)
                .bind(xml.as_deref().unwrap_or(&entry.body.content))
                .bind(entry.author_agent_id)
                .bind(&entry.created_at)
                .execute(&mut **tx)
                .await
                .map_err(|error| stage("copy a legacy BPMN Process revision", error))?;
            }
            query(ADOPT)
                .bind(id)
                .bind(content)
                .bind(&source.title)
                .bind(source.revision)
                .bind(source.lock_version)
                .bind(source.owner_agent_id)
                .bind(source.owner_user_id)
                .bind(source.deleted_at.is_some())
                .execute(&mut **tx)
                .await
                .map_err(|error| stage("install a compiled BPMN Process definition", error))?;
            archive_exported_process_source(tx, database, &exported).await?;
        }
    }
}

struct DefinitionStorage;

impl NativeAction for DefinitionStorage {
    fn can_resume_on_current_schema(&self) -> bool {
        // The published schema already included bpmn_xml. An interrupted
        // transfer can have a compatible receipt without a new column or a
        // Rust expansion seal. The remaining binding, source bytes, revisions
        // and sharing policy all live in tables retained after contraction.
        // The usual prerequisite and ownership checks still apply.
        true
    }

    fn spec(&self) -> ActionSpec {
        ActionSpec {
            key: KEY,
            phase: "after_expand",
            checksum: CHECKSUM,
            required: true,
            compatible_checksums: &[],
            requires_schema: &[
                "process_definitions.code",
                "process_definitions.document_id",
                "process_definitions.bpmn_xml",
                "process_definitions.share_id",
                "process_definition_revisions.bpmn_xml",
                "documents.document_format",
                "documents.file_id",
                "document_revisions.file_id",
            ],
            when_any: &[Trigger::ColumnAdded("process_definitions.bpmn_xml")],
        }
    }

    async fn satisfied(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        database: &Settings,
    ) -> Result<bool, String> {
        // The binding set is exactly the historical postcondition. Hold the
        // same lock until the framework commits both effects and the receipt.
        // Deliberately include soft-deleted definitions and never require a
        // manufactured schema delta when a compatible receipt is unfinished.
        lock_cohort(tx, database).await?;
        query_scalar(
            "SELECT NOT EXISTS (SELECT 1 FROM public.process_definitions
              WHERE code IS NOT NULL AND document_id IS NOT NULL)",
        )
        .fetch_one(&mut **tx)
        .await
        .map_err(|error| sql_diagnostic(database, "verify legacy BPMN Process bindings", &error))
    }

    async fn apply(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        database: &Settings,
        _previously_completed: bool,
    ) -> Result<(), String> {
        match adopt(tx, database).await? {
            Transfer::Complete => Ok(()),
            // Return an error, not a false postcondition: the framework must
            // roll back earlier Process writes before persisting the failed
            // receipt. There is no host fallback in a journaled action.
            Transfer::RequiresHistoricalStorage => {
                Err("Legacy BPMN Process storage requires an unported owner reader".into())
            }
            Transfer::RequiresHistoricalCompiler => {
                Err("Legacy BPMN Process definition is outside the compiled migration profile".into())
            }
        }
    }
}

/// Assemble the strict action for qualification independently of the release
/// catalogue. The hybrid declaration remains authoritative for workflows
/// requiring a historical owner until the native profile is complete.
pub fn register(catalogue: &mut Catalogue) -> Result<(), String> {
    catalogue.register("app.process.definition_storage", DefinitionStorage)
}

async fn transfer(database: &Settings) -> Result<bool, String> {
    let mut connection = database
        .connect_for_write("galaris-process-definition-storage")
        .await?;
    let mut tx = connection
        .begin()
        .await
        .map_err(|error| sql_diagnostic(database, "begin legacy BPMN Process transfer", &error))?;
    let result = adopt(&mut tx, database)
        .await
        .map(|transfer| matches!(transfer, Transfer::Complete));
    match result {
        Ok(true) => {
            tx.commit().await.map_err(|error| {
                sql_diagnostic(database, "commit legacy BPMN Process transfer", &error)
            })?;
            Ok(true)
        }
        result => match (result, tx.rollback().await) {
            (result, Ok(())) => result,
            (Ok(_), Err(error)) => Err(sql_diagnostic(
                database,
                "roll back legacy BPMN Process transfer",
                &error,
            )),
            (Err(cause), Err(error)) => Err(format!(
                "{cause}\n{}",
                sql_diagnostic(database, "roll back legacy BPMN Process transfer", &error)
            )),
        },
    }
}

pub fn run(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), String> {
    let request: Request = serde_json::from_value(receive(input)?)
        .map_err(|_| "invalid legacy BPMN Process request")?;
    let response: Value = match request {
        Request::Compile { xml } => json!({"workflow": bpmn_linear_compiler::compile(&xml)}),
        Request::Transfer { database } => {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|_| "could not start legacy BPMN Process transfer")?;
            json!({"transferred": runtime.block_on(transfer(&database))?})
        }
    };
    send(output, response).map_err(str::to_owned)
}
