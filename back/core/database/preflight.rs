//! Read-only checks on the target PostgreSQL database.
use serde_json::Value;
#[cfg(test)]
use serde_json::json;
use sqlx::{Connection, PgConnection, postgres::PgConnectOptions};
use std::env;

#[cfg(test)]
#[path = "tests/preflight.rs"]
mod tests;

pub async fn command(
    arguments: &[String],
    read_stdin: impl FnOnce() -> Result<Value, String>,
    verify_identity: impl AsyncFnOnce(PgConnection) -> Result<(), String>,
) -> Option<Result<(), String>> {
    let [group, task, args @ ..] = arguments else {
        return None;
    };
    if group != "dbadmin" {
        return None;
    }
    Some(match (task.as_str(), args) {
        ("empty-database", [flag]) if flag == "--stdin" => match read_stdin() {
            Ok(settings) => empty_database(Some(&settings)).await,
            Err(error) => Err(error),
        },
        ("empty-database", []) => empty_database(None).await,
        ("verify-python-database", []) => {
            preflight(None, async { verify_identity(read_only_database(None).await?).await }).await
        }
        _ => return None,
    })
}

async fn read_only_database(config: Option<&Value>) -> Result<PgConnection, String> {
    let get = |name: &str| {
        match config {
            Some(values) => values[name].as_str().map(str::to_owned),
            None => env::var(name).ok(),
        }
        .filter(|s| !s.is_empty())
        .ok_or("Missing PostgreSQL setting")
    };
    let options = PgConnectOptions::new_without_pgpass()
        .host(&get("POSTGRES_HOST")?)
        .port(
            get("POSTGRES_PORT")?
                .parse()
                .map_err(|_| "Invalid PostgreSQL port")?,
        )
        .database(&get("POSTGRES_DB")?)
        .username(&get("POSTGRES_USER")?)
        .password(&get("POSTGRES_PASSWORD")?)
        .options([("default_transaction_read_only", "on")]);
    PgConnection::connect_with(&options)
        .await
        .map_err(|_| "Cannot connect to the target PostgreSQL database".into())
}

// Bound the entire read-only probe, including a stalled response after login.
// The connection belongs to the probe and is dropped on cancellation.
async fn preflight(
    config: Option<&Value>,
    operation: impl Future<Output = Result<(), String>>,
) -> Result<(), String> {
    let value = match config {
        Some(values) => values["DB_PROBE_TIMEOUT_SECONDS"].as_str().map(str::to_owned),
        None => env::var("DB_PROBE_TIMEOUT_SECONDS").ok(),
    };
    let seconds = super::settings::db_probe_seconds(value.as_deref(), 10);
    super::settings::db_probe(seconds, operation)
        .await
        .map_err(|_| "PostgreSQL preflight timed out".to_string())?
}

async fn empty_database(config: Option<&Value>) -> Result<(), String> {
    preflight(config, verify_empty(config)).await
}

async fn verify_empty(config: Option<&Value>) -> Result<(), String> {
    let mut db = read_only_database(config).await?;
    let empty:bool=sqlx::query_scalar("SELECT NOT EXISTS (SELECT FROM pg_catalog.pg_namespace WHERE nspname !~ '^pg_' AND nspname NOT IN ('information_schema','public'))
   AND NOT EXISTS (SELECT FROM pg_catalog.pg_depend WHERE refclassid='pg_namespace'::regclass AND refobjid='public'::regnamespace)
   AND NOT EXISTS (SELECT FROM pg_catalog.pg_extension WHERE extname <> 'plpgsql')
   AND NOT EXISTS (SELECT FROM pg_catalog.pg_largeobject_metadata)")
        .fetch_one(&mut db).await.map_err(|_|"PostgreSQL catalogue preflight failed")?;
    if !empty {
        return Err("A fresh installation requires an empty PostgreSQL database".into());
    }
    Ok(())
}
