//! Offline installation checks. The Compose input contains credentials and
//! must never be written to disk or reflected in diagnostics.
use serde_json::{Value, json};
use sqlx::{Connection, PgConnection, postgres::PgConnectOptions};
use std::{collections::BTreeSet, env};

#[cfg(target_os = "linux")]
mod prepare;
mod python;
#[cfg(test)]
#[path = "tests/volume/mod.rs"]
mod tests;

const CATALOGUE: &str = "/data/plugins/catalog";
type Check<T> = Result<T, &'static str>;

pub(crate) async fn command(arguments: &[String]) -> Option<Result<(), String>> {
    let [group, task, args @ ..] = arguments else {
        return None;
    };
    if group != "dbadmin" {
        return None;
    }
    let input = || crate::read_json::<Value>("-");
    Some(match (task.as_str(), args) {
        ("fresh-layout", [project]) => input()
            .and_then(|config| layout(&config, project).map_err(String::from))
            .map(|out| print!("{out}")),
        ("volume-overlay", []) => input()
            .and_then(|config| overlay(&config).map_err(String::from))
            .map(|out| println!("{out}")),
        ("empty-database", [flag]) if flag == "--compose" => match input() {
            Ok(config) => empty_database(Some(&config["services"]["back"]["environment"])).await,
            Err(error) => Err(error),
        },
        ("empty-database", []) => empty_database(None).await,
        ("python-layout", [directory, project]) => input()
            .and_then(|v| python::layout(&v, directory, project).map_err(String::from))
            .map(|out| print!("{out}")),
        ("verify-python-database", []) => python_database().await,
        ("empty-directory", []) => match std::fs::read_dir("/probe") {
            Ok(mut entries) => match entries.next() {
                None => Ok(()),
                Some(Ok(_)) => Err("Data directory is not empty".into()),
                Some(Err(error)) => Err(format!("Cannot list the data directory: {error}")),
            },
            Err(error) => Err(format!("Cannot open the data directory: {error}")),
        },
        #[cfg(target_os = "linux")]
        ("init-data-volume", []) => prepare::run(prepare::Mode::Fresh),
        #[cfg(target_os = "linux")]
        ("init-data-volume", [flag]) if flag == "--runs-only" => prepare::run(prepare::Mode::Runs),
        #[cfg(target_os = "linux")]
        ("init-data-volume", [flag]) if flag == "--from-python" => {
            prepare::run(prepare::Mode::Python)
        }
        _ => return None,
    })
}

fn identity(value: &str) -> Check<(u32, u32)> {
    let invalid = "Invalid application data owner";
    let (uid, gid) = value.split_once(':').ok_or(invalid)?;
    let parse = |s: &str| {
        s.parse::<u32>()
            .ok()
            .filter(|n| *n > 0 && *n < u32::MAX && n.to_string() == s)
            .ok_or(invalid)
    };
    let uid = parse(uid)?;
    if uid == 65534 {
        return Err(invalid);
    }
    Ok((uid, parse(gid)?))
}

fn catalogue(config: &Value) -> Check<&str> {
    let path = config["services"]["backend"]["environment"]["PLUGIN_CATALOG_DIRECTORY"]
        .as_str()
        .unwrap_or(CATALOGUE);
    validate_catalogue(path)
}

fn validate_catalogue(path: &str) -> Check<&str> {
    if !path.starts_with("/data/")
        || path[1..].split('/').any(|p| matches!(p, "" | "." | ".."))
        || path.chars().any(char::is_control)
    {
        return Err("Invalid plugin catalogue path");
    }
    Ok(path)
}

fn mounts(service: &Value) -> Check<&Vec<Value>> {
    service["volumes"]
        .as_array()
        .ok_or("Missing application mounts")
}

fn root<'a>(service: &'a Value, target: &str) -> Check<(&'a str, &'a str)> {
    let mut list = mounts(service)?.iter().filter(|v| v["target"] == target);
    let m = list.next().ok_or("Missing application data mount")?;
    if list.next().is_some()
        || m["read_only"] == true
        || m["volume"]["subpath"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
    {
        return Err("A single writable storage root without a volume subpath is required");
    }
    Ok((
        m["type"].as_str().ok_or("Missing mount type")?,
        m["source"].as_str().ok_or("Missing mount source")?,
    ))
}

fn store(config: &Value, (kind, name): (&str, &str), out: &mut String) -> Check<()> {
    match kind {
        "volume"
            if config["volumes"].get(name).is_some()
                && !matches!(
                    name,
                    "postgres_data"
                        | "browser_credentials"
                        | "code_credentials"
                        | "executor_control"
                        | "code_profiles"
                ) =>
        {
            Ok(())
        }
        "bind"
            if name.starts_with('/')
                && name != "/"
                && !name.contains([',', '"'])
                && !name.chars().any(char::is_control)
                && name.trim_end() == name =>
        {
            out.push_str(&format!("bind {name}\n"));
            Ok(())
        }
        _ => Err("A dedicated application volume or absolute bind directory is required"),
    }
}

fn layout(config: &Value, project: &str) -> Check<String> {
    if config["name"] != project {
        return Err("Project name mismatch");
    }
    let mut out = String::new();
    for group in ["volumes", "networks"] {
        let mut names = BTreeSet::new();
        for resource in config[group]
            .as_object()
            .ok_or("Missing Compose resources")?
            .values()
        {
            let name = resource["name"].as_str().ok_or("Missing resource name")?;
            if name.is_empty()
                || !name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
                || !names.insert(name)
            {
                return Err("Ambiguous resource name");
            }
            if resource["external"] == true
                || (!resource["driver_opts"].is_null()
                    && !resource["driver_opts"]
                        .as_object()
                        .is_some_and(|m| m.is_empty()))
                || (group == "volumes" && resource["driver"].as_str().unwrap_or("local") != "local")
            {
                return Err("External or customized Docker resource");
            }
            out.push_str(&format!("{group} {name}\n"));
        }
    }
    let services = &config["services"];
    let backend = &services["backend"];
    let env = &backend["environment"];
    let database = env["POSTGRES_DB"].as_str().ok_or("Missing database name")?;
    if env["POSTGRES_PASSWORD"].as_str().is_none_or(str::is_empty)
        || matches!(database, "" | "postgres" | "template0" | "template1")
        || database.contains('=')
        || database.contains("://")
    {
        return Err("Invalid database credentials or name");
    }
    let legacy = [
        "AUTH_SECRET_KEY",
        "AUTH_WEBHOOK_TOKEN",
        "WEB_PUSH_VAPID_PRIVATE_KEY",
        "WEB_PUSH_VAPID_PUBLIC_KEY",
        "WEB_PUSH_VAPID_SUBJECT",
        "WEB_PUSH_DELAY_SECONDS",
        "BROWSER_EXECUTOR_TOKEN",
        "LOGFIRE_TOKEN",
        "BROWSER_SESSION_TTL_SECONDS",
        "BROWSER_MAX_SESSIONS",
        "MESSENGER_MAX_INLINE_MB",
        "PYDANTIC_AI_BINARY_INPUT_MAX_BYTES",
        "WEB_CONCURRENCY",
        "HEALTHCHECK_URL",
    ];
    if legacy
        .iter()
        .any(|k| env[*k].as_str().is_some_and(|v| !v.is_empty()))
    {
        return Err("Legacy secrets or preferences require an upgrade");
    }
    if let Some(pg) = services.get("postgres") {
        if root(pg, "/var/lib/postgresql")? != ("volume", "postgres_data")
            || mounts(pg)?.len() != 1
            || env["POSTGRES_HOST"] != "postgres"
            || env["POSTGRES_PORT"] != "5432"
            || ["POSTGRES_USER", "POSTGRES_DB", "POSTGRES_PASSWORD"]
                .iter()
                .any(|k| env[*k] != pg["environment"][*k])
        {
            return Err("Embedded PostgreSQL storage or target mismatch");
        }
        out.push_str("database embedded\n");
    } else {
        out.push_str("database external\n");
    }
    let data = root(backend, "/data")?;
    let ssh_disabled = services["back"]["environment"]["SSH_EXECUTOR_ENABLED"] == "false";
    if (!ssh_disabled && data != root(&services["ssh-executor"], "/data")?)
        || catalogue(config)? != CATALOGUE
    {
        return Err("Inconsistent application storage layout");
    }
    for mount in mounts(backend)? {
        let target = mount["target"].as_str().ok_or("Missing mount target")?;
        if target.starts_with("/data/") && target != "/data/ssh-executor/run" {
            if target != "/data/files" {
                return Err("Unsupported split application storage");
            }
            let files = root(backend, target)?;
            if files == data {
                return Err("Overlapping file storage");
            }
            store(config, files, &mut out)?;
        }
    }
    store(config, data, &mut out)?;
    let owner = services["back"]["user"].as_str().unwrap_or("1000:1000");
    identity(owner)?;
    out.push_str(&format!("identity {owner}\n"));
    Ok(out)
}

fn overlay(config: &Value) -> Check<String> {
    let services = &config["services"];
    let user = services["back"]["user"]
        .as_str()
        .ok_or("Missing storage overlay identity")?;
    identity(user)?;
    let catalogue = catalogue(config)?;
    let mut volumes = Vec::new();
    for mount in mounts(&services["backend"])? {
        let target = mount["target"].as_str().ok_or("Missing mount target")?;
        if target != "/data"
            && (!target.starts_with("/data/") || target == "/data/ssh-executor/run")
        {
            continue;
        }
        if mount["read_only"] == true
            || !matches!(mount["type"].as_str(), Some("bind" | "volume"))
            || mount["source"].as_str().is_none_or(str::is_empty)
        {
            return Err("Invalid application volume");
        }
        volumes.push(mount);
    }
    if volumes.is_empty() {
        return Err("Missing application storage");
    }
    let env = json!({"GALARIS_VOLUME_OWNER":user,"PLUGIN_CATALOG_DIRECTORY":catalogue});
    Ok(format!(
        "services:\n  back:\n    environment: {env}\n    volumes: !override {}",
        json!(volumes)
    )
    .replace('$', "$$"))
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
    let seconds = crate::core::settings::db_probe_seconds(value.as_deref(), 10);
    crate::core::settings::db_probe(seconds, operation)
        .await
        .map_err(|_| "PostgreSQL preflight timed out".to_string())?
}

// A redirected host, empty database or lost key must never be treated as a
// new installation. A retry may already have renamed tasks to work.
async fn python_database() -> Result<(), String> {
    preflight(None, verify_identity()).await
}

async fn verify_identity() -> Result<(), String> {
    use crate::core::params::{crypto::Encryption, reveal_auth_key};
    let mut db = read_only_database(None).await?;
    let stored = sqlx::query_scalar::<_, String>(
        "SELECT value FROM public.params WHERE name='AUTH_SECRET_KEY'
         AND to_regclass('public.users') IS NOT NULL AND to_regclass('public.documents') IS NOT NULL
         AND COALESCE(to_regclass('public.tasks'),to_regclass('public.work')) IS NOT NULL",
    )
    .fetch_one(&mut db)
    .await
    .map_err(|_| "Cannot verify the existing Galaris database and signing identity")?;
    let key = env::var("ENCRYPTION_MASTER_KEY").map_err(|_| "Missing encryption master key")?;
    let encryption =
        Encryption::from_master_key(Some(&key), env::var("APP_ENV").as_deref() == Ok("dev"))?;
    reveal_auth_key(Some(&stored), &encryption)
        .map_err(|_| "Cannot authenticate the installed Galaris signing identity")?;
    Ok(())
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
