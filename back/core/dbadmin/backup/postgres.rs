use super::*;
use std::process::{Command, Stdio};

pub(super) struct Postgres {
    pub(super) database: String,
    variables: Environment,
    private: Vec<String>,
}

impl Postgres {
    pub(super) fn new(installed: &Environment) -> Result<Self> {
        let setting = |name: &str, default: &str| {
            installed
                .get(name)
                .cloned()
                .or_else(|| env::var(name).ok())
                .unwrap_or_else(|| default.into())
        };
        let database = setting("POSTGRES_DB", "galaris");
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
        let mut variables = Environment::new();
        for (suffix, default) in [
            ("HOST", "postgres"),
            ("PORT", "5432"),
            ("USER", "galaris"),
            ("PASSWORD", ""),
        ] {
            variables.insert(
                format!("PG{suffix}"),
                setting(&format!("POSTGRES_{suffix}"), default),
            );
        }
        let seconds = crate::core::settings::db_probe_seconds(
            Some(&setting("DB_PROBE_TIMEOUT_SECONDS", "")), 10,
        );
        variables.insert("PGCONNECT_TIMEOUT".into(), seconds.to_string());
        let mut private = Vec::new();
        for name in KEYS.into_iter().chain(["POSTGRES_PASSWORD"]) {
            for secret in [installed.get(name).cloned(), env::var(name).ok()]
                .into_iter()
                .flatten()
            {
                if !secret.is_empty() {
                    private.push(secret);
                }
            }
        }
        private.sort_by_key(|s| std::cmp::Reverse(s.len()));
        Ok(Self {
            database,
            variables,
            private,
        })
    }

    pub(super) fn endpoint(&self) -> String {
        let address = (
            &self.variables["PGHOST"],
            &self.variables["PGPORT"],
            &self.variables["PGUSER"],
        );
        hex::encode(Sha256::digest(json!(address).to_string()))
    }

    pub(super) fn redact(&self, message: &str) -> String {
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
        let clients = Path::new("/opt/backup-clients");
        let bundled = matches!(program, "pg_dump" | "pg_restore") && clients.is_dir();
        let mut command = if bundled {
            Command::new(clients.join(program))
        } else {
            Command::new(program)
        };
        command
            .env_clear()
            .envs(&self.variables)
            .env("PATH", env::var_os("PATH").unwrap_or_default())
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
    pub(super) fn sql(&self, statement: &str) -> Result<String> {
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
    pub(super) fn version(&self) -> Result<String> {
        self.sql("SHOW server_version_num")
    }
    pub(super) fn dump(&self, path: &Path) -> Result<()> {
        self.execute(
            "pg_dump",
            Some(&self.database),
            &["--format=custom", "--file"],
            Some(path),
        )?;
        self.inspect(path)
    }
    pub(super) fn inspect(&self, path: &Path) -> Result<()> {
        self.execute("pg_restore", None, &["--list", "--"], Some(path))
            .map(drop)
    }
    pub(super) fn import(&self, staged: &str, path: &Path) -> Result<()> {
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
