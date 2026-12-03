//! Install the canonical schema on a fresh PostgreSQL database without Python.
//!
//! A populated database is verified, never upgraded by this entry point.
//! A schema receipt deliberately says nothing about data convergence.

use std::cell::Cell;
use std::future::Future;
use std::io::{BufRead, Write};
use std::time::Duration;

use galaris_database::{PgConnection, Settings, query_scalar};
use galaris_runtime_protocol::{receive, send};
use serde::Deserialize;
use serde_json::json;

use crate::APPLICATION_NAME;
use crate::atlas_sync::AtlasSync;
use crate::atlas_target::{CleanupRequest, TargetRequest};
use crate::{postgres, sync_lock};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Request {
    pub(crate) database: Settings,
    pub(crate) lock_timeout_ms: u32,
    pub(crate) command_timeout_ms: u32,
}

pub fn run(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), String> {
    let request: Request = serde_json::from_value(receive(input)?)
        .map_err(|_| "invalid DbAdmin fresh schema request")?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| format!("start DbAdmin fresh schema runtime: {error}"))?;
    let (status, ()) = runtime.block_on(initialize_then(&request, async { Ok(()) }))
        .map_err(|error| request.database.scrub_secrets(&error))?;
    send(output, json!({"schema": status})).map_err(str::to_owned)
}

pub(crate) async fn initialize_then<T>(
    request: &Request,
    work: impl Future<Output = Result<T, String>>,
) -> Result<(&'static str, T), String> {
    verify_and_run(request, true, |_| {}, async |_, _| Ok(((), false)), async |()| work.await).await
}

/// Prepare durable startup admission under the same advisory lock as DDL.
/// Only bootstrap's journal-only proof can opt a nonempty database into DDL.
pub(crate) async fn initialize_bootstrap_then<P, T>(
    request: &Request,
    stage: impl Fn(&'static str),
    prepare: impl AsyncFnOnce(&TargetRequest, bool) -> Result<(P, bool), String>,
    work: impl AsyncFnOnce(P) -> Result<T, String>,
) -> Result<(&'static str, T), String> {
    verify_and_run(request, true, stage, prepare, work).await
}

pub(crate) async fn verify_existing_then<T>(
    request: &Request,
    work: impl Future<Output = Result<T, String>>,
) -> Result<T, String> {
    verify_and_run(request, false, |_| {}, async |_, _| Ok(((), false)), async |()| work.await)
        .await.map(|(_, value)| value)
}

/// Installation as a phase of a larger synchronized operation. The caller
/// holds the same monitored advisory lock and owns cancelled-target cleanup.
pub(crate) async fn initialize_bootstrap_locked<P, T>(
    request: &Request,
    active_target: &Cell<Option<String>>,
    stage: impl Fn(&'static str),
    prepare: impl AsyncFnOnce(&TargetRequest, bool) -> Result<(P, bool), String>,
    work: impl AsyncFnOnce(P) -> Result<T, String>,
) -> Result<(&'static str, T), String> {
    let (status, plan) = install_or_verify(request, active_target, true, &stage, prepare).await?;
    Ok((status, work(plan).await?))
}

async fn verify_and_run<P, T>(
    request: &Request,
    allow_install: bool,
    stage: impl Fn(&'static str),
    prepare: impl AsyncFnOnce(&TargetRequest, bool) -> Result<(P, bool), String>,
    work: impl AsyncFnOnce(P) -> Result<T, String>,
) -> Result<(&'static str, T), String> {
    if request.lock_timeout_ms == 0 || !(1_000..=86_400_000).contains(&request.command_timeout_ms) {
        return Err("invalid DbAdmin fresh schema timeout".into());
    }
    let database = &request.database;
    let active_target = Cell::new(None);
    let operation = sync_lock::with_lock(
        database,
        Duration::from_millis(request.lock_timeout_ms.into()),
        async {
            let (status, plan) = install_or_verify(request, &active_target, allow_install, &stage, prepare).await?;
            Ok((status, work(plan).await?))
        },
    )
    .await;
    if let Err(primary) = operation {
        let Some(schema) = active_target.take() else {
            return Err(primary);
        };
        // The Atlas future is dropped on lock loss. Try its exact, unique
        // comparison namespace cleanup even when that skipped Atlas's own cleanup.
        let cleanup = CleanupRequest { database: database.clone(), schema };
        return match cleanup.cleanup().await {
            Ok(()) => Err(primary),
            Err(error) => Err(format!("{primary}\nfresh schema cleanup also failed: {error}")),
        };
    }
    operation
}

async fn install_or_verify<P>(
    request: &Request,
    active_target: &Cell<Option<String>>,
    allow_install: bool,
    stage: &impl Fn(&'static str),
    prepare: impl AsyncFnOnce(&TargetRequest, bool) -> Result<(P, bool), String>,
) -> Result<(&'static str, P), String> {
    stage("schema_admission");
    let database = &request.database;
    let unsupported = postgres::unsupported_objects(database).await?;
    if !unsupported.is_empty() {
        return Err(format!("fresh schema admission refused unsupported public objects: {}", unsupported.join(", ")));
    }
    let mut connection = database.connect_read_only(APPLICATION_NAME).await?;
    let populated = public_populated(&mut connection, database).await?;
    if !populated && !allow_install {
        return Err("DbAdmin action recovery requires an existing canonical schema".into());
    }
    let nonce = query_scalar::<_, String>("SELECT replace(gen_random_uuid()::text, '-', '')")
        .fetch_one(&mut connection)
        .await
        .map_err(|error| format!("allocate DbAdmin comparison namespace: {}", database.diagnostic(&error)))?;
    let schema = format!("dbadmin_dev_{nonce}");
    let target = TargetRequest {
        database: database.clone(),
        schema: schema.clone(),
        target_sql: None,
        statement_timeout_ms: request.command_timeout_ms,
        nullable_columns: Vec::new(),
    };
    let (plan, journal_only_resume) = prepare(&target, populated).await?;
    let installing = allow_install && (!populated || journal_only_resume);
    if !installing && !public_extensions_ready(&mut connection, database).await? {
        return Err("fresh schema admission refused changes to an existing database; run DbAdmin convergence".into());
    }
    drop(connection);
    let verify = |dry_run| AtlasSync {
        target: TargetRequest {
            database: database.clone(),
            schema: schema.clone(),
            target_sql: None,
            statement_timeout_ms: request.command_timeout_ms,
            nullable_columns: Vec::new(),
        },
        timeout_ms: request.command_timeout_ms,
        dry_run,
        expansion_config: None,
    };
    active_target.set(Some(schema.clone()));
    if installing {
        stage("atlas_apply");
        verify(false).run().await?;
    }
    // Let Atlas decide exact convergence. The transition projection can
    // report representational differences which are not applicable DDL.
    stage("atlas_verify");
    let changed = verify(true).run().await?.changed;
    active_target.set(None);
    if changed {
        if !installing {
            return Err("fresh schema admission refused changes to an existing database; run DbAdmin convergence".into());
        }
        return Err("fresh schema verification found a remaining Atlas change".into());
    }
    Ok((if installing { "initialized" } else { "current" }, plan))
}

pub(crate) async fn public_extensions_ready(
    connection: &mut PgConnection,
    database: &Settings,
) -> Result<bool, String> {
    query_scalar(
        "SELECT count(*) = 2 FROM pg_catalog.pg_extension e
         JOIN pg_catalog.pg_namespace n ON n.oid = e.extnamespace
         WHERE n.nspname = 'public' AND e.extname IN ('vector', 'pg_trgm')",
    ).fetch_one(connection).await.map_err(|error| database.diagnostic(&error))
}

pub(crate) async fn public_populated(
    connection: &mut PgConnection,
    database: &Settings,
) -> Result<bool, String> {
    query_scalar(
        "SELECT EXISTS (
            SELECT 1 FROM pg_catalog.pg_class c
            JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
            WHERE n.nspname = 'public'
              AND NOT EXISTS (SELECT 1 FROM pg_catalog.pg_depend d WHERE
                    d.classid = 'pg_catalog.pg_class'::regclass AND d.objid = c.oid AND d.deptype = 'e')
        ) OR EXISTS (
            SELECT 1 FROM pg_catalog.pg_type t
            JOIN pg_catalog.pg_namespace n ON n.oid = t.typnamespace
            WHERE n.nspname = 'public' AND t.typelem = 0
              AND NOT EXISTS (SELECT 1 FROM pg_catalog.pg_depend d WHERE
                    d.classid = 'pg_catalog.pg_type'::regclass AND d.objid = t.oid AND d.deptype = 'e')
        )",
    )
    .fetch_one(connection)
    .await
    .map_err(|error| database.diagnostic(&error))
}
