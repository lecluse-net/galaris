//! Offline installation archives. Unlike the schema-oriented DDL backup,
//! these preserve the PostgreSQL dump, the data tree and the recovery keys.
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    env,
    fs::{self, File},
    io::{self, Result},
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::{Path, PathBuf},
};
use uuid::Uuid;

mod archive;
use crate::core::dbadmin::backup as postgres;
mod restore;
#[cfg(test)]
#[path = "tests/mod.rs"]
mod tests;

#[track_caller]
fn failure(message: impl std::fmt::Display) -> io::Error {
    io::Error::other(format!("{message} at {}", std::panic::Location::caller()))
}

fn check(condition: bool, message: &str) -> Result<()> {
    if !condition {
        return Err(failure(message));
    }
    Ok(())
}

fn workspace<T>(
    parent: &Path,
    operation: &str,
    action: impl FnOnce(&Path) -> Result<T>,
) -> Result<T> {
    let dir = parent.join(format!(".galaris-{operation}-{}", Uuid::new_v4().simple()));
    fs::DirBuilder::new().mode(0o700).create(&dir)?;
    let result = action(&dir);
    if let Err(cleanup) = fs::remove_dir_all(&dir) {
        eprintln!(
            "Backup workspace cleanup failed at {}:{}: {cleanup}",
            file!(),
            line!()
        );
        if result.is_ok() {
            return Err(cleanup);
        }
    }
    result
}

type Environment = BTreeMap<String, String>;
const KEYS: [&str; 2] = ["ENCRYPTION_MASTER_KEY", "AUTH_SECRET_KEY"];

// Restore swaps whole entries in the data root. The same selection must apply
// to the snapshot, both verification passes, the safety copy and the swap.
#[derive(Default)]
struct Selection {
    excluded: std::collections::BTreeSet<String>,
}

impl Selection {
    fn exclude(&mut self, name: &str) -> Result<()> {
        check(Path::new(name).file_name() == Some(name.as_ref()),
              "Expected an entry directly under the data root")?;
        self.excluded.insert(name.to_owned());
        Ok(())
    }

    fn excludes(&self, path: &Path) -> bool {
        path.iter().next().and_then(|v| v.to_str())
            .is_some_and(|name| self.excluded.contains(name))
    }

    fn full(&self) -> bool {
        self.excluded.is_empty()
    }

    fn manifest(&self) -> Vec<String> {
        self.excluded.iter().map(|name| format!("/data/{name}")).collect()
    }
}

struct Context {
    data: PathBuf,
    configuration: PathBuf,
    state: PathBuf,
    postgres: postgres::Postgres,
    secrets: Environment,
    verify_key: String,
    selection: Selection,
}

impl Context {
    fn load(data: PathBuf, configuration: PathBuf, state: PathBuf, installed: &Path) -> Result<Self> {
        let root = fs::symlink_metadata(&data)?;
        check(root.is_dir(), "Data root must be a real directory")?;
        let witness = env::var("GALARIS_BACKUP_ROOT").ok();
        if let Some(expected) = &witness {
            check(
                *expected == format!("{}:{}", root.dev(), root.ino()),
                "Data root changed during maintenance",
            )?;
            if let Ok(expected) = env::var("GALARIS_BACKUP_RUNS") {
                let runs = fs::symlink_metadata(data.join("runs"))?;
                check(
                    runs.is_dir() && expected == format!("{}:{}", runs.dev(), runs.ino()),
                    "Run storage changed during maintenance",
                )?;
            }
        }
        let mut current = Environment::new();
        let configured = installed.try_exists()?;
        if configured {
            let entries: Vec<String> = serde_json::from_reader(File::open(installed)?)
                .map_err(|_| failure("Invalid installed environment"))?;
            for item in &entries {
                if let Some((key, value)) = item.split_once('=')
                    && (KEYS.contains(&key) || key.starts_with("POSTGRES_"))
                {
                    current.insert(key.to_owned(), value.to_owned());
                }
            }
        } else {
            check(witness.is_none(), "Missing installed environment")?;
        }
        if witness.is_some() {
            for name in [
                "POSTGRES_HOST",
                "POSTGRES_PORT",
                "POSTGRES_DB",
                "POSTGRES_USER",
                "POSTGRES_PASSWORD",
                KEYS[0],
            ] {
                check(
                    current.get(name).is_some_and(|s| !s.is_empty()),
                    "Incomplete installed database or encryption settings",
                )?;
            }
        }
        let mut secrets = Environment::new();
        for key in KEYS {
            if configured && key == KEYS[1] && !current.contains_key(key) {
                continue;
            }
            secrets.insert(
                key.to_owned(),
                current
                    .get(key)
                    .cloned()
                    .or_else(|| env::var(key).ok())
                    .unwrap_or_default(),
            );
        }
        // The offline launcher pins the installed key. A direct invocation
        // may supply a recovery key without changing the safety copy.
        let verify_key = if witness.is_some() {
            secrets[KEYS[0]].clone()
        } else {
            env::var(KEYS[0]).unwrap_or_else(|_| secrets[KEYS[0]].clone())
        };
        let postgres = postgres::Postgres::new(&current)?;
        Ok(Self {
            data,
            configuration,
            state,
            postgres,
            secrets,
            verify_key,
            selection: Selection::default(),
        })
    }
}

pub(crate) fn run(args: &[String]) -> std::result::Result<(), String> {
    let usage = "Usage: galaris-backend backup (save|verify|restore|recover) ARCHIVE [--exclude ENTRY ... | --include-files 1] [--data DIR] [--configuration FILE] [--state DIR]";
    let [operation, filename, options @ ..] = args else {
        return Err(usage.into());
    };
    let mut data = PathBuf::from("/data");
    let mut configuration = PathBuf::from("/installation.env");
    let mut state = PathBuf::from("/restore-state");
    let mut selection = Selection::default();
    let mut full = false;
    for pair in options.chunks(2) {
        let [key, value] = pair else {
            return Err(usage.into());
        };
        match key.as_str() {
            "--include-files" if value == "1" && selection.full() => full = true,
            "--exclude" if !full => selection.exclude(value).map_err(|e| e.to_string())?,
            "--data" => data = PathBuf::from(value),
            "--state" => state = PathBuf::from(value),
            "--configuration" => configuration = PathBuf::from(value),
            _ => return Err(usage.into()),
        }
    }
    let archive = Path::new(filename);
    let mut ctx = Context::load(
        data,
        configuration,
        state,
        Path::new("/installed-environment.json"),
    )
    .map_err(|error| {
        format!(
            "Backup initialization failed: {error} at {}:{}",
            file!(),
            line!()
        )
    })?;
    // Keep the original CLI's partial scope for callers predating --exclude.
    if !full && selection.full() {
        selection.exclude("files").map_err(|e| e.to_string())?;
    }
    ctx.selection = selection;
    if full && !fs::symlink_metadata(ctx.data.join("files")).is_ok_and(|m| m.is_dir()) {
        return Err("Full backup requires a real files directory".into());
    }
    let result = match operation.as_str() {
        "recover" => ctx.recover(archive),
        "verify" => ctx.postgres.check_restore_access().and_then(|_| {
            workspace(parent(archive), "verify", |dir| {
                ctx.verify(archive, dir).map(drop)
            })
        }),
        "save" => ctx.save(archive),
        "restore" => ctx.restore(archive),
        _ => return Err(usage.into()),
    };
    result.map_err(|error| {
        format!(
            "Backup {operation} failed: {} at {}:{}",
            ctx.postgres.redact(&error.to_string()),
            file!(),
            line!()
        )
    })
}

fn parent(path: &Path) -> &Path {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}
