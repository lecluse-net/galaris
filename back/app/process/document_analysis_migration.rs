//! Move historical document analyses out of the Process catalogue.

use std::io::{BufRead, Write};

use galaris_database::{Row, Settings, query, query_scalar};
use galaris_dbadmin::native_action::sql_diagnostic;
use galaris_dbadmin::native_data::{Catalogue, ReconcileContext, ReconcileEvent};
use galaris_llm::legacy_analysis_import::{ImportPlan, LegacyAnalysis};
use galaris_runtime_protocol::{receive, send};
use galaris_task::process_await_retirement::{CommittedTasks, PendingAmendments};
use serde::Deserialize;
use serde_json::json;

use crate::legacy_workflow_transition::{resolve_wait_with_amendments, transaction};

#[cfg(test)]
#[path = "document_analysis_migration_tests.rs"]
mod tests;

pub const GROUP: &str = "app.process.document_analysis_migration";
pub const KEY: &str = "app.process.move_document_analyses";

const CANDIDATES: &str = "
    SELECT d.id FROM public.process_definitions AS d
    JOIN public.services AS s ON s.id = d.service_id
    WHERE s.code = 'galaris' AND d.engine_process_id ~ '^galaris:[0-9]+:document_analysis$'
    ORDER BY d.id FOR UPDATE OF d FOR SHARE OF s";

const IDENTITIES: &str = "
    SELECT r.id::text AS run_id, r.deleted_at IS NULL AS live,
           jsonb_typeof(r.launch_snapshot) IS DISTINCT FROM 'object' AS needs_legacy,
           r.await_task_id::text, r.await_resolved_at IS NOT NULL AS resolved,
           r.launch_snapshot->'process_label' AS process_label, r.launch_snapshot->'workflow_id' AS workflow_id,
           r.engine_metadata->'input_preparation' AS input_preparation,
           r.engine_metadata->>'pending_inference' AS pending_inference,
           r.output::text, r.error_message, r.status
    FROM public.process_runs AS r WHERE r.process_id = ANY($1)
    ORDER BY r.process_id, r.id FOR UPDATE";

const ANALYSIS: &str = "
    SELECT r.launcher_agent_id, r.task_id::text AS task_id,
           CASE WHEN r.deleted_at IS NULL AND d.deleted_at IS NULL THEN r.idempotency_key END AS idempotency_key,
           r.input::text AS input, r.engine_metadata::text AS engine_metadata,
           (r.launch_snapshot || jsonb_build_object('claimed', r.engine_run_id IS NOT NULL))::text AS dispatch,
           CASE WHEN r.status IN ('success', 'error', 'cancelled', 'unknown', 'cancelling')
                THEN r.status ELSE 'running' END AS status,
           coalesce(r.output, 'null'::jsonb)::text AS output,
           CASE WHEN r.error_code IS NULL OR r.error_code = '' THEN 'null'::jsonb
                ELSE jsonb_build_object('code', r.error_code, 'message',
                    coalesce(nullif(r.error_message, ''), 'Analysis failed')) END::text AS error
    FROM public.process_runs AS r JOIN public.process_definitions AS d ON d.id = r.process_id
    WHERE r.id = $1::text::uuid";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    database: Settings,
}

async fn migrate(database: &Settings) -> Result<Option<CommittedTasks>, String> {
    transaction(database, async |tx, notices| {
        let diagnostic = |stage, error| sql_diagnostic(database, stage, &error);
        // Freeze both candidate identity and run membership. A concurrent run
        // insertion must acquire a FK key share on the selected definition.
        query("LOCK TABLE public.process_definitions IN SHARE ROW EXCLUSIVE MODE")
            .execute(&mut **tx)
            .await
            .map_err(|error| diagnostic("lock legacy analysis definitions", error))?;
        let definitions: Vec<i32> = query_scalar(CANDIDATES)
            .fetch_all(&mut **tx)
            .await
            .map_err(|error| diagnostic("select legacy analysis definitions", error))?;
        let mut ids = Vec::new();
        let mut pending = Vec::new();
        let rows = query(IDENTITIES)
            .bind(&definitions)
            .fetch_all(&mut **tx)
            .await
            .map_err(|error| diagnostic("lock legacy analysis runs", error))?;
        for row in &rows {
            if row
                .try_get::<bool, _>("needs_legacy")
                .map_err(|error| diagnostic("check legacy analysis run", error))?
            {
                return Ok(false);
            }
            ids.push(
                row.try_get(0)
                    .map_err(|error| diagnostic("read legacy analysis identity", error))?,
            );
            pending.push(row.try_get("pending_inference")
                .map_err(|error| diagnostic("read the frozen analysis checkpoint", error))?);
        }
        let plan = ImportPlan::prepare(tx, &ids, &pending)
            .await
            .map_err(|error| diagnostic("freeze existing analysis inference authority", error))?;
        for id in &ids {
            let row = query(ANALYSIS)
                .bind(id)
                .fetch_one(&mut **tx)
                .await
                .map_err(|error| diagnostic("read legacy analysis snapshot", error))?;
            let unpack = || -> Result<_, galaris_database::Error> {
                Ok(LegacyAnalysis {
                    id,
                    agent_id: row.try_get("launcher_agent_id")?,
                    task_id: row.try_get("task_id")?,
                    idempotency_key: row.try_get("idempotency_key")?,
                    input: row.try_get("input")?,
                    checkpoint: row.try_get("engine_metadata")?,
                    dispatch: row.try_get("dispatch")?,
                    status: row.try_get("status")?,
                    output: row.try_get("output")?,
                    error: row.try_get("error")?,
                })
            };
            plan.apply(
                tx,
                unpack().map_err(|error| diagnostic("decode legacy analysis snapshot", error))?,
            )
            .await
            .map_err(|error| diagnostic("adopt legacy analysis and paid inference", error))?;
        }
        for row in &rows {
            if row
                .try_get::<bool, _>("live")
                .map_err(|error| diagnostic("check active legacy analysis", error))?
                && !resolve_wait_with_amendments(
                    tx,
                    row,
                    "Analysis moved to document_analysis_get with the same run identifier.",
                    PendingAmendments::Apply,
                    notices,
                )
                .await
                .map_err(|error| diagnostic("complete legacy analysis Task await", error))?
            {
                return Ok(false);
            }
        }
        for id in definitions {
            query("DELETE FROM public.process_runs WHERE process_id = $1")
                .bind(id)
                .execute(&mut **tx)
                .await
                .map_err(|error| diagnostic("delete migrated analysis Process runs", error))?;
            query("DELETE FROM public.process_definitions WHERE id = $1")
                .bind(id)
                .execute(&mut **tx)
                .await
                .map_err(|error| {
                    diagnostic("delete migrated analysis Process definition", error)
                })?;
        }
        Ok(true)
    })
    .await
}

async fn reconcile(context: ReconcileContext<'_>) -> Result<(), String> {
    if migrate(context.database).await?.is_none() {
        return Err("Analysis transfer could not verify the persisted Process or Task binding; no changes committed".into());
    }
    // The restarted scheduler reads the committed continuation. Only the
    // interactive command needs to return the optional in-process wake hint.
    (context.report)(ReconcileEvent::Progress)
}

pub fn register(catalogue: &mut Catalogue) -> Result<(), String> {
    catalogue.register_reconciler(GROUP, KEY, &["app.services.mandatory.services"], true, reconcile)
}

pub fn run(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), String> {
    let request: Request = serde_json::from_value(receive(input)?)
        .map_err(|_| "invalid legacy document analysis migration request")?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| "could not start legacy document analysis migration")?;
    let tasks = runtime.block_on(migrate(&request.database))?;
    send(output, json!({"moved": tasks.is_some(), "tasks": tasks})).map_err(str::to_owned)
}
