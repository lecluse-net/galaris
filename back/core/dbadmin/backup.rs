//! PostgreSQL dumps and staged database replacement for instance backups.
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, io::{self, Result}, path::Path};

type Environment = BTreeMap<String, String>;

#[track_caller]
fn failure(message: impl std::fmt::Display) -> io::Error {
    io::Error::other(format!("{message} at {}", std::panic::Location::caller()))
}

fn check(condition: bool, message: &str) -> Result<()> {
    if !condition { return Err(failure(message)); }
    Ok(())
}

fn identifier(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}
fn literal(name: &str) -> String {
    format!("E'{}'", name.replace('\\', "\\\\").replace('\'', "''"))
}


use std::process::{Command, Stdio};

pub struct Postgres {
    pub database: String,
    variables: Environment,
    private: Vec<String>,
    clients: Option<std::path::PathBuf>,
}

impl Postgres {
    pub fn new(
        database: String,
        variables: BTreeMap<String, String>,
        mut private: Vec<String>,
        clients: Option<std::path::PathBuf>,
    ) -> Result<Self> {
        // libpq also accepts connection strings in --dbname. Only a single,
        // exact PostgreSQL database name may be used for a replacement.
        check(
            !database.is_empty()
                && database.len() <= 63
                && !database.contains('=')
                && !database.contains("://")
                && !database.contains('\0'),
            "Invalid PostgreSQL database name",
        )?;
        private.sort_by_key(|s| std::cmp::Reverse(s.len()));
        Ok(Self { database, variables, private, clients })
    }

    pub fn endpoint(&self) -> String {
        let address = (
            self.variables.get("PGHOST"),
            self.variables.get("PGPORT"),
            self.variables.get("PGUSER"),
        );
        hex::encode(Sha256::digest(json!(address).to_string()))
    }

    pub fn redact(&self, message: &str) -> String {
        let mut redacted = message.to_owned();
        for value in &self.private {
            redacted = redacted.replace(value, "***");
        }
        redacted
    }

    fn execute(
        &self,
        program: &str,
        db: Option<&str>,
        args: &[&str],
        path: Option<&Path>,
    ) -> Result<String> {
        let clients = self.clients.as_deref().unwrap_or_else(|| Path::new(""));
        let bundled = matches!(program, "pg_dump" | "pg_restore") && clients.is_dir();
        let mut command = if bundled {
            Command::new(clients.join(program))
        } else {
            Command::new(program)
        };
        command
            .env_clear()
            .envs(&self.variables)
            .stdin(Stdio::null())
            .arg("--no-password");
        if bundled {
            command.env("LD_LIBRARY_PATH", clients);
        }
        if let Some(name) = db {
            command.arg("--dbname").arg(name);
        }
        command.args(args);
        if let Some(path) = path {
            command.arg(path).stdout(Stdio::null());
        }
        let result = command
            .output()
            .map_err(|e| failure(format!("Cannot execute {program}: {e}")))?;
        let warning = self.redact(&String::from_utf8_lossy(&result.stderr));
        if !result.status.success() {
            return Err(failure(format!(
                "{program} failed ({}): {warning}",
                result.status
            )));
        }
        if !warning.is_empty() {
            eprintln!("{program} stderr (exit 0): {warning}");
        }
        Ok(String::from_utf8_lossy(&result.stdout).trim().to_owned())
    }
    fn sql(&self, statement: &str) -> Result<String> {
        self.execute(
            "psql",
            Some("postgres"),
            &[
                "-X",
                "--set",
                "ON_ERROR_STOP=1",
                "--tuples-only",
                "--no-align",
                "--command",
                statement,
            ],
            None,
        )
    }
    pub fn version(&self) -> Result<String> {
        self.sql("SHOW server_version_num")
    }
    pub fn dump(&self, path: &Path) -> Result<()> {
        self.execute(
            "pg_dump",
            Some(&self.database),
            &["--format=custom", "--file"],
            Some(path),
        )?;
        self.inspect(path)
    }
    pub fn inspect(&self, path: &Path) -> Result<()> {
        self.execute("pg_restore", None, &["--list", "--"], Some(path))
            .map(drop)
    }
    pub fn import(&self, staged: &str, path: &Path) -> Result<()> {
        // Use the installed schema without its rows. Delay indexes, triggers
        // and foreign keys until COPY has populated even cyclic references.
        let has_tables = self.execute(
            "psql",
            Some(&self.database),
            &[
                "-XAt",
                "--set",
                "ON_ERROR_STOP=1",
                "--command",
                "SELECT EXISTS (
                    SELECT FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace
                    WHERE c.relkind IN ('r','p') AND n.nspname !~ '^pg_'
                      AND n.nspname <> 'information_schema'
                      AND NOT EXISTS (SELECT FROM pg_depend d
                        WHERE d.classid='pg_class'::regclass AND d.objid=c.oid AND d.deptype='e')
                )",
            ],
            None,
        )?;
        let schema = path.with_file_name("target-schema.dump");
        match has_tables.as_str() {
            "f" => return self.restore_section(staged, path, &[]),
            "t" => self.execute(
                "pg_dump",
                Some(&self.database),
                &["--format=custom", "--schema-only", "--file"],
                Some(&schema),
            )?,
            _ => return Err(failure("Cannot determine target database structure")),
        };
        self.restore_section(staged, &schema, &["--section=pre-data"])?;
        self.restore_section(staged, path, &["--data-only"])?;
        self.restore_section(staged, &schema, &["--section=post-data"])
    }

    fn restore_section(&self, staged: &str, path: &Path, section: &[&str]) -> Result<()> {
        let mut args = vec!["--exit-on-error", "--no-owner", "--single-transaction"];
        args.extend_from_slice(section);
        args.push("--");
        self.execute("pg_restore", Some(staged), &args, Some(path))
            .map(drop)
    }
}

impl Postgres {
    pub fn check_restore_access(&self) -> Result<()> {
        check(
            !matches!(
                self.database.as_str(),
                "postgres" | "template0" | "template1"
            ),
            "Refusing to replace a PostgreSQL maintenance database",
        )?;
        let rights = self.sql(&format!(
            "SELECT d.datallowconn AND (r.rolsuper OR (r.rolcreatedb AND pg_has_role(r.oid, d.datdba, 'USAGE')))
             FROM pg_catalog.pg_database d CROSS JOIN pg_catalog.pg_roles r
             WHERE r.rolname=current_user AND d.datname={}",
            literal(&self.database)
        ))?;
        check(
            rights == "t",
            "Restore requires an accessible target, database ownership and CREATEDB",
        )
    }


    pub fn database_ids(&self, staged: &str, previous: &str) -> Result<Value> {
        let query = format!(
            "SELECT json_build_array((SELECT oid::bigint FROM pg_database WHERE datname={}),
                (SELECT oid::bigint FROM pg_database WHERE datname={}),
                (SELECT oid::bigint FROM pg_database WHERE datname={}))",
            literal(&self.database),
            literal(staged),
            literal(previous)
        );
        Ok(serde_json::from_str(&self.sql(&query)?)?)
    }


    pub fn create_staging(&self, name: &str) -> Result<()> {
        self.sql(&format!("CREATE DATABASE {} TEMPLATE template0", identifier(name))).map(drop)
    }

    pub fn discard(&self, name: &str) -> Result<()> {
        self.sql(&format!("DROP DATABASE IF EXISTS {}", identifier(name))).map(drop)
    }

    pub fn exists(&self, name: &str) -> Result<bool> {
        match self.sql(&format!("SELECT EXISTS(SELECT 1 FROM pg_database WHERE datname={})", literal(name)))?.as_str() {
            "t" => Ok(true),
            "f" => Ok(false),
            _ => Err(failure("Uncertain database swap outcome")),
        }
    }

    pub fn fence(&self) -> Result<()> {
        self.sql(&format!("ALTER DATABASE {} ALLOW_CONNECTIONS false", identifier(&self.database)))?;
        self.sql(&format!("SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE datname={} AND pid<>pg_backend_pid()", literal(&self.database))).map(drop)
    }

    pub fn reopen(&self) -> Result<()> {
        self.sql(&format!("ALTER DATABASE {} ALLOW_CONNECTIONS true", identifier(&self.database))).map(drop)
    }

    pub fn exchange(&self, aside: &str, incoming: &str) -> Result<()> {
        let original = identifier(&self.database);
        self.sql(&format!(
            "BEGIN; ALTER DATABASE {original} RENAME TO {}; ALTER DATABASE {} RENAME TO {original}; COMMIT",
            identifier(aside), identifier(incoming)
        )).map(drop)
    }
}
