//! Reconcile the Document access projection under the live sharing lock.

use std::io::{BufRead, Write};

use galaris_database::{Connection, Postgres, Settings, Transaction, query};
use galaris_dbadmin::native_action::sql_diagnostic;
use galaris_runtime_protocol::{receive, send};
use serde::Deserialize;
use serde_json::json;

const FULL_POLICIES: &str = "SELECT id FROM share_configs WHERE resource_kind = 'document'";
const SCOPED_POLICIES: &str = "SELECT id FROM share_configs WHERE resource_kind = 'document' AND id = ANY($1::text[]::uuid[])";
const SHARING_LOCK: &str = "SELECT pg_catalog.pg_advisory_xact_lock(1195656264, 0)";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    database: Settings,
}

pub fn run(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), String> {
    let request: Request = serde_json::from_value(receive(input)?)
        .map_err(|_| "invalid Document effective-access request")?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all().build()
        .map_err(|error| format!("start Document effective-access runtime: {error}"))?;
    runtime.block_on(reconcile(&request.database))?;
    send(output, json!({"status": "reconciled"})).map_err(str::to_owned)
}

/// Rebuild the committed projection, after sharing inheritance has converged.
///
/// Interactive sharing uses the same SQL inside its existing transaction
/// because uncommitted policy edits must be visible to its projection.
pub async fn reconcile(database: &Settings) -> Result<(), String> {
    let mut connection = database.connect_for_write("galaris-document-access-reconciler").await
        .map_err(|error| format!("connect Document effective-access reconciler: {error}"))?;
    let mut tx = connection.begin().await
        .map_err(|error| sql_diagnostic(database, "begin Document effective-access reconciliation", &error))?;
    let result = async {
        lock_sharing(&mut tx, database).await?;
        project(&mut tx, database, None).await
    }.await;
    match result {
        Ok(()) => tx.commit().await.map_err(|error| {
            sql_diagnostic(database, "commit Document effective-access reconciliation", &error)
        }),
        Err(cause) => match tx.rollback().await {
            Ok(()) => Err(cause),
            Err(error) => Err(format!("{cause}\n{}", sql_diagnostic(database, "rollback Document effective-access reconciliation", &error))),
        },
    }
}

pub(super) async fn lock_sharing(
    tx: &mut Transaction<'_, Postgres>, database: &Settings,
) -> Result<(), String> {
    query("SET LOCAL search_path TO pg_catalog, public").execute(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "select the Document reconciliation schema", &error))?;
    query(SHARING_LOCK).execute(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "lock resource sharing", &error))?;
    Ok(())
}

pub(super) async fn project(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, shares: Option<&[String]>,
) -> Result<(), String> {
    if shares.is_some_and(|ids| ids.is_empty()) {
        return Ok(());
    }
    let statement = include_str!("effective_sharing.sql")
        .replace("{policies}", if shares.is_some() { SCOPED_POLICIES } else { FULL_POLICIES })
        .replace("{source_scope}", "true")
        .replace("{target_scope}", "true");
    let query = query(&statement);
    let query = if let Some(ids) = shares { query.bind(ids) } else { query };
    query.execute(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "reconcile Document effective access", &error))?;
    Ok(())
}
