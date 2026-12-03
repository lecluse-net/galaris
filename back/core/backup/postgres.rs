use std::env;
use std::io::{self, Read, Write};
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::{Command, Stdio};

use zeroize::Zeroizing;

use crate::{Error, archive::{VerifiedBackup, control_file, open_regular}};

const MAX_DIAGNOSTIC: usize = 8_000;

pub(crate) struct Installation {
    host: String,
    port: String,
    user: String,
    database: String,
    password: Zeroizing<String>,
    key: Zeroizing<String>,
    auth: Zeroizing<String>,
    installed_key: Option<Zeroizing<String>>,
    installed_auth: Option<Zeroizing<String>>,
    has_installed_environment: bool,
}

fn setting(name: &'static str, default: &str) -> Result<String, Error> {
    match env::var(name) {
        Ok(value) => Ok(value),
        Err(env::VarError::NotPresent) => Ok(default.to_owned()),
        Err(_) => Err(Error::new(format!("Invalid UTF-8 setting {name}"))),
    }
}

fn tail(mut source: impl Read, max: usize) -> io::Result<Zeroizing<Vec<u8>>> {
    let mut buffer = Zeroizing::new([0_u8; 8192]);
    let mut kept = Zeroizing::new(Vec::new());
    loop {
        let count = source.read(&mut buffer[..])?;
        if count == 0 {
            return Ok(kept);
        }
        kept.extend_from_slice(&buffer[..count]);
        if kept.len() > max {
            let overflow = kept.len() - max;
            kept.drain(..overflow);
        }
    }
}

impl Installation {
    pub(crate) fn read(file: &Path) -> Result<Self, Error> {
        let mut settings = Self {
            host: setting("POSTGRES_HOST", "postgres")?,
            port: setting("POSTGRES_PORT", "5432")?,
            user: setting("POSTGRES_USER", "galaris")?,
            database: setting("POSTGRES_DB", "galaris")?,
            password: Zeroizing::new(setting("POSTGRES_PASSWORD", "")?),
            key: Zeroizing::new(setting("ENCRYPTION_MASTER_KEY", "")?),
            auth: Zeroizing::new(setting("AUTH_SECRET_KEY", "")?),
            installed_key: None,
            installed_auth: None,
            has_installed_environment: false,
        };
        match open_regular(file) {
            Ok(file) => {
                settings.use_installed(&control_file(file)?)?;
                settings.has_installed_environment = true;
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) => return Err(Error::io("open installed backup environment", error)),
        }
        Ok(settings)
    }

    fn use_installed(&mut self, bytes: &[u8]) -> Result<(), Error> {
        let entries = Zeroizing::new(serde_json::from_slice::<Vec<String>>(bytes)
            .map_err(|_| Error::new("Invalid installed backup environment"))?);
        for entry in entries.iter() {
            let Some((name, value)) = entry.split_once('=') else { continue };
            match name {
                "POSTGRES_HOST" => self.host = value.into(),
                "POSTGRES_PORT" => self.port = value.into(),
                "POSTGRES_USER" => self.user = value.into(),
                "POSTGRES_DB" => self.database = value.into(),
                "POSTGRES_PASSWORD" => self.password = Zeroizing::new(value.into()),
                // Verification uses the intended restore key from the
                // launcher's current environment, not the pre-restore key.
                "ENCRYPTION_MASTER_KEY" => self.installed_key = Some(Zeroizing::new(value.into())),
                "AUTH_SECRET_KEY" => self.installed_auth = Some(Zeroizing::new(value.into())),
                _ => continue,
            }
        }
        Ok(())
    }

    pub(crate) fn encryption_key(&self) -> &str { &self.key }

    pub(crate) fn database(&self) -> &str { &self.database }

    pub(crate) fn installed_secrets(&self) -> (&str, &str) {
        (
            self.installed_key.as_ref().unwrap_or(&self.key).as_str(),
            self.installed_auth.as_ref().unwrap_or(&self.auth).as_str(),
        )
    }

    pub(crate) fn recovery_secrets(&self) -> (Option<&str>, Option<&str>) {
        if self.has_installed_environment {
            return (self.installed_key.as_ref().map(|value| value.as_str()),
                    self.installed_auth.as_ref().map(|value| value.as_str()));
        }
        let (key, auth) = self.installed_secrets();
        (Some(key), Some(auth))
    }

    pub(crate) fn redact(&self, message: &str, extra_secrets: &[&str]) -> String {
        let (installed_key, installed_auth) = self.installed_secrets();
        let mut secrets = vec![self.password.as_str(), self.key.as_str(), self.auth.as_str(), installed_key, installed_auth];
        secrets.extend_from_slice(extra_secrets);
        secrets.retain(|secret| !secret.is_empty());
        secrets.sort_unstable_by_key(|secret| std::cmp::Reverse(secret.len()));
        secrets.into_iter().fold(message.replace('\0', ""), |text, secret| text.replace(secret, "***"))
    }

    fn client(&self, name: &'static str) -> Command {
        let mut program = Command::new(name);
        program.env("PGHOST", &self.host).env("PGPORT", &self.port).env("PGUSER", &self.user)
            .env("PGPASSWORD", self.password.as_str()).env("PGCONNECT_TIMEOUT", "10");
        program
    }

    pub(crate) fn server_major(&self, backup: &VerifiedBackup<'_>, diagnostics: &mut dyn Write) -> Result<u32, Error> {
        Ok(self.server_version(&backup.secrets_for_redaction(), diagnostics)? / 10_000)
    }

    pub(crate) fn server_version(&self, extra_secrets: &[&str], diagnostics: &mut dyn Write) -> Result<u32, Error> {
        let mut program = self.client("psql");
        program.args(["-X", "--no-password", "--set", "ON_ERROR_STOP=1", "--tuples-only", "--no-align",
            "--dbname", "postgres", "--command", "SHOW server_version_num"]);
        let stdout = self.run("psql", &mut program, true, extra_secrets, diagnostics)?;
        std::str::from_utf8(&stdout).ok().and_then(|value| value.trim().parse::<u32>().ok())
            .filter(|value| *value >= 10_000).ok_or_else(|| Error::new("Invalid PostgreSQL server version result"))
    }

    pub(crate) fn verify_dump(&self, backup: &VerifiedBackup<'_>, diagnostics: &mut dyn Write) -> Result<(), Error> {
        self.check_dump(&backup.dump_path(), &backup.secrets_for_redaction(), diagnostics)
    }

    fn check_dump(&self, path: &Path, extra_secrets: &[&str], diagnostics: &mut dyn Write) -> Result<(), Error> {
        let mut program = Command::new("pg_restore");
        // The trailer/TOC reader is a local check and needs no credentials
        // and no database name. In particular it must never replay SQL.
        program.args(["--list", "--"]).arg(path).env_remove("PGPASSWORD");
        self.run("pg_restore", &mut program, false, extra_secrets, diagnostics).map(|_| ())
    }

    pub(crate) fn write_dump(&self, path: &Path, diagnostics: &mut dyn Write) -> Result<(), Error> {
        let mut program = self.client("pg_dump");
        // PGDATABASE is a literal libpq environment setting, not a URI
        // escaped onto argv. --file receives a private absolute path.
        program.env("PGDATABASE", &self.database)
            .args(["--no-password", "--format=custom", "--file"]).arg(path);
        self.run("pg_dump", &mut program, false, &[], diagnostics)?;
        self.check_dump(path, &[], diagnostics)
    }

    pub(crate) fn maintenance_sql(
        &self, sql: &str, extra_secrets: &[&str], diagnostics: &mut dyn Write,
    ) -> Result<Zeroizing<Vec<u8>>, Error> {
        let mut program = self.client("psql");
        program.args(["-X", "--no-password", "--set", "ON_ERROR_STOP=1", "--tuples-only", "--no-align",
            "--dbname", "postgres", "--command", sql]);
        self.run("psql", &mut program, true, extra_secrets, diagnostics)
    }

    pub(crate) fn restore_dump(
        &self, database: &str, backup: &VerifiedBackup<'_>, diagnostics: &mut dyn Write,
    ) -> Result<(), Error> {
        let mut program = self.client("pg_restore");
        program.args(["--no-password", "--dbname", database, "--exit-on-error", "--no-owner",
            "--single-transaction", "--"]).arg(backup.dump_path());
        self.run("pg_restore", &mut program, false, &backup.secrets_for_redaction(), diagnostics).map(|_| ())
    }

    fn run(&self, name: &'static str, program: &mut Command, read_stdout: bool,
           extra_secrets: &[&str], diagnostics: &mut dyn Write) -> Result<Zeroizing<Vec<u8>>, Error> {
        let (installed_key, installed_auth) = self.installed_secrets();
        let mut secrets = vec![self.password.as_str(), self.key.as_str(), self.auth.as_str(), installed_key, installed_auth];
        secrets.extend_from_slice(extra_secrets);
        secrets.retain(|secret| !secret.is_empty());
        secrets.sort_unstable_by_key(|secret| std::cmp::Reverse(secret.len()));
        let lookbehind = secrets.first().map_or(0, |secret| secret.len());
        let mut child = program
            .env_remove("ENCRYPTION_MASTER_KEY").env_remove("AUTH_SECRET_KEY").env_remove("POSTGRES_PASSWORD")
            .stdin(Stdio::null()).stderr(Stdio::piped())
            .stdout(if read_stdout { Stdio::piped() } else { Stdio::null() })
            .spawn().map_err(|error| Error::io(name, error))?;
        // Drain both streams to EOF so noisy real clients cannot deadlock
        // the launcher and their log cannot grow unbounded in memory.
        let stderr = child.stderr.take().ok_or_else(|| Error::new("Missing PostgreSQL stderr stream"))?;
        let stdout = child.stdout.take();
        let (stderr, stdout, status) = std::thread::scope(|scope| {
            let error_stream = scope.spawn(move || tail(stderr, MAX_DIAGNOSTIC + lookbehind));
            let stdout = stdout.map_or_else(|| Ok(Zeroizing::new(Vec::new())), |stream| tail(stream, 1024));
            let status = child.wait();
            (error_stream.join(), stdout, status)
        });
        let status = status.map_err(|error| Error::io(name, error))?;
        let stderr = stderr.map_err(|_| Error::new("Reading PostgreSQL diagnostics failed"))?
            .map_err(|error| Error::io("read PostgreSQL diagnostics", error))?;
        let mut message = Zeroizing::new(String::from_utf8_lossy(&stderr).replace('\0', ""));
        for secret in secrets {
            message = Zeroizing::new(message.replace(secret, "***"));
        }
        let mut start = message.len().saturating_sub(MAX_DIAGNOSTIC);
        while !message.is_char_boundary(start) { start += 1; }
        let sanitized = message[start..].trim_end();
        let exit = status.code().map_or_else(|| format!("signal {}", status.signal().unwrap_or_default()), |code| format!("exit {code}"));
        if !status.success() {
            return Err(Error::new(format!("{name} failed ({exit}): {sanitized}")));
        }
        if !sanitized.is_empty() {
            writeln!(diagnostics, "{name} stderr ({exit}): {sanitized}")
                .map_err(|error| Error::io("persist backup PostgreSQL warnings", error))?;
        }
        stdout.map_err(|error| Error::io("read PostgreSQL result", error))
    }
}
