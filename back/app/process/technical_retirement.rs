//! Retire exact legacy technical workflows and settle their deferred permissions.

use std::io::{BufRead, Write};

use galaris_database::{Row, Settings, query, query_scalar};
use galaris_dbadmin::native_action::sql_diagnostic;
use galaris_dbadmin::native_data::{Catalogue, ReconcileContext, ReconcileEvent};
use galaris_runtime_protocol::{receive, send};
use galaris_services::authorization_storage::settle_retired_process;
use galaris_task::process_await_retirement::{CommittedTasks, PendingAmendments};
use serde::Deserialize;
use serde_json::json;

use crate::legacy_workflow_transition::{resolve_wait_with_amendments, transaction};

pub const GROUP: &str = "app.process.technical_retirement";
pub const AVATAR_KEY: &str = "app.process.remove_avatar_workflows";
pub const CATALOG_REFRESH_KEY: &str = "app.process.remove_catalog_refresh_workflows";
const DEPENDENCIES: &[&str] = &["app.services.mandatory.services"];

const DEFINITIONS: &str = "
    SELECT d.id FROM public.process_definitions AS d
    JOIN public.services AS s ON s.id = d.service_id
    WHERE s.code = $1 AND d.engine_process_id ~ $2
    ORDER BY d.id FOR UPDATE OF d FOR SHARE OF s";

const ACTIVE_RUNS: &str = "
    WITH runs AS MATERIALIZED (
        SELECT id, process_id, deleted_at, status, await_task_id, await_resolved_at,
               launch_snapshot, engine_metadata, output, error_message
        FROM public.process_runs
        WHERE process_id = ANY($1)
        ORDER BY process_id, id FOR UPDATE
    )
    SELECT id::text AS run_id, await_task_id::text, await_resolved_at IS NOT NULL AS resolved,
        launch_snapshot->'process_label' AS process_label, launch_snapshot->'workflow_id' AS workflow_id,
        engine_metadata->'input_preparation' AS input_preparation, output::text, error_message, status,
        status = 'success' AS succeeded,
        jsonb_typeof(launch_snapshot) IS DISTINCT FROM 'object'
            OR status NOT IN (
                'queued', 'running', 'waiting', 'unknown', 'cancelling', 'success', 'error', 'cancelled'
            ) AS needs_legacy,
        CASE WHEN launch_snapshot->'authorization_permit' NOT IN
            ('false'::jsonb, 'null'::jsonb, '0'::jsonb, '\"\"'::jsonb, '{}'::jsonb, '[]'::jsonb)
            THEN launch_snapshot->>'authorization_permit' END AS permit
    FROM runs WHERE deleted_at IS NULL ORDER BY process_id, id";

fn permit_hex(text: &str) -> Option<String> {
    // Historical snapshots may contain any of the textual forms accepted by Python's UUID.
    let value = text
        .replace("urn:", "")
        .replace("uuid:", "")
        .trim_matches(['{', '}'])
        .replace('-', "");
    (value.len() == 32 && value.bytes().all(|byte| byte.is_ascii_hexdigit())).then_some(value)
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Workflow {
    Avatar,
    CatalogRefresh,
}

impl Workflow {
    fn key(self) -> &'static str {
        match self {
            Self::Avatar => AVATAR_KEY,
            Self::CatalogRefresh => CATALOG_REFRESH_KEY,
        }
    }

    fn identity(self) -> (&'static str, &'static str) {
        match self {
            Self::Avatar => ("agent", "^agent_admin:[0-9]+:avatar$"),
            Self::CatalogRefresh => ("service", "^service_admin:[0-9]+:catalog_refresh$"),
        }
    }

    fn retired_message(self) -> &'static str {
        match self {
            Self::Avatar => {
                "Avatar generation now uses a direct function; this obsolete workflow was removed."
            }
            Self::CatalogRefresh => {
                "Catalogue refresh now uses direct app.services functions; retry the unfinished agents there."
            }
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    database: Settings,
    workflow: Workflow,
}

async fn retire(database: &Settings, workflow: Workflow) -> Result<Option<CommittedTasks>, String> {
    transaction(database, async |tx, notices| {
        let error = |stage, cause| format!("{stage}: {}", database.diagnostic(&cause));
        // Freeze definition membership as well as current rows. FOR UPDATE on
        // the selected definitions also excludes new runs through their FK.
        query("LOCK TABLE public.process_definitions IN SHARE ROW EXCLUSIVE MODE")
            .execute(&mut **tx)
            .await
            .map_err(|cause| error("lock technical Process definitions", cause))?;
        let (service, pattern) = workflow.identity();
        let definitions: Vec<i32> = query_scalar(DEFINITIONS)
            .bind(service)
            .bind(pattern)
            .fetch_all(&mut **tx)
            .await
            .map_err(|cause| error("select technical Process definitions", cause))?;
        let runs = query(ACTIVE_RUNS)
            .bind(&definitions)
            .fetch_all(&mut **tx)
            .await
            .map_err(|cause| error("inspect technical Process runs", cause))?;
        let mut settlements = Vec::new();
        for row in &runs {
            let needs_legacy: bool = row
                .try_get("needs_legacy")
                .map_err(|cause| error("read technical Process retirement eligibility", cause))?;
            if needs_legacy {
                return Ok(false);
            }
            let permit: Option<String> = row
                .try_get("permit")
                .map_err(|cause| error("read retired technical Process authorization", cause))?;
            if let Some(permit) = permit {
                let Some(id) = permit_hex(&permit) else {
                    // Preserve the legacy failure on malformed permits, without logging
                    // untrusted launch data or making partial writes.
                    return Ok(false);
                };
                let succeeded: bool = row
                    .try_get("succeeded")
                    .map_err(|cause| error("read retired technical Process outcome", cause))?;
                settlements.push((id.to_ascii_lowercase(), succeeded));
            }
        }
        // The original handler ordered definitions and stopped settling a permit once it
        // left executing. Keep a stable order even if old runs reference the same permit.
        for (permit, succeeded) in settlements {
            settle_retired_process(tx, &permit, succeeded)
                .await
                .map_err(|cause| {
                    sql_diagnostic(database, "settle retired Process authorization", &cause)
                })?;
        }
        for run in &runs {
            if !resolve_wait_with_amendments(
                tx,
                run,
                workflow.retired_message(),
                PendingAmendments::Apply,
                notices,
            )
            .await
            .map_err(|error| {
                sql_diagnostic(database, "complete retired Process Task await", &error)
            })? {
                return Ok(false);
            }
        }
        for id in definitions {
            // Apply the original deletion order. Foreign keys own cascades,
            // immutable audit retention, and any rejection of a live reference.
            query("DELETE FROM public.process_runs WHERE process_id = $1")
                .bind(id)
                .execute(&mut **tx)
                .await
                .map_err(|cause| error("delete retired technical Process runs", cause))?;
            query("DELETE FROM public.process_definitions WHERE id = $1")
                .bind(id)
                .execute(&mut **tx)
                .await
                .map_err(|cause| error("delete retired technical Process definition", cause))?;
        }
        Ok(true)
    })
    .await
}

async fn reconcile(context: ReconcileContext<'_>, workflow: Workflow) -> Result<(), String> {
    if retire(context.database, workflow).await?.is_none() {
        return Err(format!("{} could not verify the persisted wait or authorization; no changes committed", workflow.key()));
    }
    // Installation has no attached Task scheduler or socket audience. The
    // scheduler reads committed runnable Tasks on its next scan. Interactive
    // callers of the command below retain one postcommit hint via its receipt.
    (context.report)(ReconcileEvent::Progress)
}

pub fn register(catalogue: &mut Catalogue) -> Result<(), String> {
    for workflow in [Workflow::Avatar, Workflow::CatalogRefresh] {
        catalogue.register_reconciler(GROUP, workflow.key(), DEPENDENCIES, true,
            async move |context| reconcile(context, workflow).await)?;
    }
    Ok(())
}

pub fn run(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), String> {
    let request: Request = serde_json::from_value(receive(input)?)
        .map_err(|_| "invalid technical Process retirement request")?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| "could not start technical Process retirement")?;
    let tasks = runtime.block_on(retire(&request.database, request.workflow))?;
    send(output, json!({"retired": tasks.is_some(), "tasks": tasks})).map_err(str::to_owned)
}
