//! Owner of the v1 offline database and filesystem restore transaction.

use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::{
    Error,
    archive::VerifiedBackup,
    postgres::Installation,
    restore_tree::TreeSwap,
    save::save_recovery,
    verify_snapshot,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Point { BeforeRestoreDump, BeforeFirstNewFile, BeforeDatabaseRename, AfterDatabaseCommit, BeforeCleanup }

#[derive(Clone, Copy, Deserialize)]
struct Database {
    oid: u32,
    connections: bool,
}

#[derive(Deserialize)]
struct Names {
    original: Option<Database>,
    staged: Option<Database>,
    previous: Option<Database>,
}

fn identifier(text: &str) -> String { format!("\"{}\"", text.replace('"', "\"\"")) }

fn literal(text: &str) -> String {
    format!("E'{}'", text.replace('\\', "\\\\").replace('\'', "''"))
}

struct DatabaseSwap<'a, 'workspace> {
    connection: &'a Installation,
    backup: &'a VerifiedBackup<'workspace>,
    original: &'a str,
    staged: String,
    previous: String,
    old: Database,
    new: Option<Database>,
}

impl DatabaseSwap<'_, '_> {
    fn query(&self, sql: &str, diagnostics: &mut dyn Write) -> Result<zeroize::Zeroizing<Vec<u8>>, Error> {
        self.connection.maintenance_sql(sql, &self.backup.secrets_for_redaction(), diagnostics)
    }

    fn states(
        connection: &Installation, backup: &VerifiedBackup<'_>, original: &str,
        staged: &str, previous: &str, diagnostics: &mut dyn Write,
    ) -> Result<Names, Error> {
        let value = |name| format!("(SELECT json_build_object('oid', oid::bigint, 'connections', datallowconn) FROM pg_catalog.pg_database WHERE datname={})", literal(name));
        let sql = format!("SELECT json_build_object('original',{},'staged',{},'previous',{})",
            value(original), value(staged), value(previous));
        let result = connection.maintenance_sql(&sql, &backup.secrets_for_redaction(), diagnostics)?;
        serde_json::from_slice(&result).map_err(|_| Error::new("Invalid PostgreSQL restore identity result"))
    }

    fn read(&self, diagnostics: &mut dyn Write) -> Result<Names, Error> {
        Self::states(self.connection, self.backup, self.original, &self.staged, &self.previous, diagnostics)
    }
}

impl<'a, 'workspace> DatabaseSwap<'a, 'workspace> {
    fn plan(
        connection: &'a Installation, backup: &'a VerifiedBackup<'workspace>, identity: &str, diagnostics: &mut dyn Write,
    ) -> Result<Self, Error> {
        let original = connection.database();
        let staged = format!("galaris_restore_{identity}");
        let previous = format!("galaris_previous_{identity}");
        let names = Self::states(connection, backup, original, &staged, &previous, diagnostics)?;
        if names.staged.is_some() || names.previous.is_some() {
            return Err(Error::new("Restore staging database already exists"));
        }
        let old = names.original.ok_or_else(|| Error::new("Restore target database does not exist"))?;
        Ok(Self { connection, backup, original, staged, previous, old, new: None })
    }

    fn stage(&mut self, diagnostics: &mut dyn Write) -> Result<(), Error> {
        self.query(&format!("CREATE DATABASE {} TEMPLATE template0", identifier(&self.staged)), diagnostics)?;
        let names = self.read(diagnostics)?;
        let new = names.staged.filter(|new| new.oid != self.old.oid)
            .ok_or_else(|| Error::new("Could not verify the new restore database identity"))?;
        self.new = Some(new);
        if !self.is_before(&names, new) { return Err(Self::ambiguous()); }
        Ok(())
    }

    fn is_before(&self, names: &Names, new: Database) -> bool {
        names.original.is_some_and(|db| db.oid == self.old.oid)
            && names.staged.is_some_and(|db| db.oid == new.oid)
            && names.previous.is_none()
    }

    fn is_after(&self, names: &Names, new: Database) -> bool {
        names.original.is_some_and(|db| db.oid == new.oid)
            && names.previous.is_some_and(|db| db.oid == self.old.oid)
            && names.staged.is_none()
    }

    fn ambiguous() -> Error { Error::new("Restore database identities are ambiguous; retain recovery and staging") }

    fn fence(&self, expected: Database, diagnostics: &mut dyn Write) -> Result<(), Error> {
        self.query(&format!("ALTER DATABASE {} ALLOW_CONNECTIONS false", identifier(self.original)), diagnostics)?;
        self.query(&format!(
            "SELECT pg_terminate_backend(pid) FROM pg_catalog.pg_stat_activity WHERE datid={} AND pid<>pg_backend_pid()",
            expected.oid), diagnostics)?;
        Ok(())
    }

    fn switch(
        &self, fault: &mut impl FnMut(Point) -> Result<(), Error>, diagnostics: &mut dyn Write,
    ) -> Result<(), Error> {
        let new = self.new.ok_or_else(Self::ambiguous)?;
        if !self.is_before(&self.read(diagnostics)?, new) { return Err(Self::ambiguous()); }
        self.fence(self.old, diagnostics)?;
        fault(Point::BeforeDatabaseRename)?;
        self.query(&format!(
            "BEGIN; ALTER DATABASE {} RENAME TO {}; ALTER DATABASE {} RENAME TO {}; COMMIT",
            identifier(self.original), identifier(&self.previous),
            identifier(&self.staged), identifier(self.original)), diagnostics)?;
        fault(Point::AfterDatabaseCommit)?;
        if !self.is_after(&self.read(diagnostics)?, new) { return Err(Self::ambiguous()); }
        Ok(())
    }

    fn reverse(&self, diagnostics: &mut dyn Write) -> Result<(), Error> {
        // A failed client may have lost the COMMIT reply. The names alone
        // do not authorize any repair; both immutable OIDs must match.
        let Some(new) = self.new else { return Ok(()) };
        let names = self.read(diagnostics)?;
        if self.is_after(&names, new) {
            self.fence(new, diagnostics)?;
            self.query(&format!(
                "BEGIN; ALTER DATABASE {} RENAME TO {}; ALTER DATABASE {} RENAME TO {}; COMMIT",
                identifier(self.original), identifier(&self.staged),
                identifier(&self.previous), identifier(self.original)), diagnostics)?;
        } else if !self.is_before(&names, new) {
            return Err(Self::ambiguous());
        }
        Ok(())
    }

    fn reopen_original(&self, diagnostics: &mut dyn Write) -> Result<(), Error> {
        let Some(new) = self.new else { return Ok(()) };
        let names = self.read(diagnostics)?;
        if !self.is_before(&names, new) { return Err(Self::ambiguous()); }
        if names.original.is_some_and(|current| current.connections != self.old.connections) {
            self.query(&format!("ALTER DATABASE {} ALLOW_CONNECTIONS {}",
                identifier(self.original), if self.old.connections { "true" } else { "false" }), diagnostics)?;
        }
        Ok(())
    }

    fn cleanup(&self, committed: bool, diagnostics: &mut dyn Write) -> Result<(), Error> {
        let Some(new) = self.new else { return Ok(()) };
        let names = self.read(diagnostics)?;
        let path = if committed && self.is_after(&names, new) { &self.previous }
            else if !committed && self.is_before(&names, new) { &self.staged }
            else { return Err(Self::ambiguous()); };
        self.query(&format!("DROP DATABASE {}", identifier(path)), diagnostics)?;
        Ok(())
    }
}

fn data_root(data: &Path) -> Result<PathBuf, Error> {
    let data: PathBuf = data.components().collect();
    let metadata = data.symlink_metadata().map_err(|error| Error::io("inspect restore data root", error))?;
    if !metadata.is_dir() { return Err(Error::new("Data root must be a real directory")); }
    data.canonicalize().map_err(|error| Error::io("resolve restore data root", error))
}

fn report_secondary(
    primary: Error, failure: Error, stage: &str, recovery: &str, diagnostics: &mut dyn Write,
) -> Error {
    if writeln!(diagnostics, "{stage}: {failure}; recovery={recovery}").is_err() {
        return Error::new(format!("{primary}; {stage} and diagnostic could not be written: {failure}; recovery={recovery}"));
    }
    primary
}

/// Restore a verified v1 archive. The maintenance launcher keeps application
/// writers offline and serialized, and must leave them stopped on return.
/// The returned file is the durable safety copy of the previous installation.
pub fn restore(
    archive: &Path, data: &Path, configuration: &Path, diagnostics: &mut dyn Write,
) -> Result<PathBuf, Error> {
    restore_with(archive, data, configuration, diagnostics, |_| Ok(()))
}

fn restore_with(
    archive: &Path, data: &Path, configuration: &Path, diagnostics: &mut dyn Write,
    mut fault: impl FnMut(Point) -> Result<(), Error>,
) -> Result<PathBuf, Error> {
    let installation = Installation::read(Path::new("/installed-environment.json"))?;
    let database = installation.database();
    if matches!(database, "postgres" | "template0" | "template1") || database.is_empty() || database.len() > 63 {
        return Err(Error::new("Refusing to replace a PostgreSQL maintenance or invalid database"));
    }
    let data = data_root(data)?;
    let archive = std::path::absolute(archive).map_err(|error| Error::io("resolve restore archive path", error))?;
    let parent = archive.parent().ok_or_else(|| Error::new("Missing restore archive parent"))?;
    if parent.canonicalize().map_err(|error| Error::io("resolve restore archive parent", error))?.starts_with(&data) {
        return Err(Error::new("Backup archives must be stored outside /data"));
    }
    let prefix = ".galaris-restore-";
    let workspace = tempfile::Builder::new().prefix(prefix).rand_bytes(32)
        .permissions(fs::Permissions::from_mode(0o700)).tempdir_in(parent)
        .map_err(|error| Error::io("create private restore workspace", error))?;
    let identity = workspace.path().file_name().and_then(|component| component.to_str()).and_then(|component| component.strip_prefix(prefix))
        .filter(|value| value.len() == 32 && value.bytes().all(|byte| byte.is_ascii_alphanumeric()))
        .ok_or_else(|| Error::new("Invalid restore workspace identity"))?;
    let recovery = parent.join(format!("before-restore-{identity}.tar.gz"));
    let result = (|| {
        let backup = verify_snapshot(&archive, workspace.path(), &installation, diagnostics)?;
        let mut db = DatabaseSwap::plan(&installation, &backup, identity, diagnostics)?;
        save_recovery(&recovery, &data, configuration, &installation, diagnostics)?;
        let safe_recovery = installation.redact(&recovery.to_string_lossy(), &backup.secrets_for_redaction());
        writeln!(diagnostics, "Recovery archive: {safe_recovery}")
            .map_err(|error| Error::new(format!(
                "{}; published recovery={safe_recovery}", Error::io("persist restore recovery location", error),
            )))?;
        let mut tree = None;
        let restored = (|| {
            db.stage(diagnostics)?;
            fault(Point::BeforeRestoreDump)?;
            installation.restore_dump(&db.staged, &backup, diagnostics)?;
            tree = Some(TreeSwap::create(&data, identity)?);
            let swap = tree.as_mut().ok_or_else(|| Error::new("Missing restore data staging"))?;
            swap.prepare(&backup)?;
            swap.install(|| fault(Point::BeforeFirstNewFile))?;
            db.switch(&mut fault, diagnostics)
        })();
        if let Err(primary) = restored {
            let reversed = (|| {
                db.reverse(diagnostics)?;
                if let Some(tree) = &mut tree { tree.reverse()?; }
                db.reopen_original(diagnostics)
            })();
            if let Err(failure) = reversed {
                return Err(report_secondary(primary, failure, "Restoration rollback failed", &safe_recovery, diagnostics));
            }
            let cleanup = (|| {
                db.cleanup(false, diagnostics)?;
                if let Some(tree) = &tree { tree.cleanup()?; }
                Ok(())
            })();
            return Err(if let Err(failure) = cleanup {
                report_secondary(primary, failure, "Restoration cleanup failed", &safe_recovery, diagnostics)
            } else { primary });
        }
        let cleanup = (|| {
            fault(Point::BeforeCleanup)?;
            db.cleanup(true, diagnostics)?;
            if let Some(tree) = &tree { tree.cleanup()?; }
            Ok(())
        })();
        cleanup.map_err(|error: Error| Error::new(format!("Restoration completed but cleanup failed: {error}; recovery={safe_recovery}")))?;
        Ok(recovery.clone())
    })();
    let cleanup = workspace.close().map_err(|error| Error::io("remove private restore workspace", error));
    match (result, cleanup) {
        (Err(primary), Err(cleanup)) => Err(report_secondary(primary, cleanup, "Restoration workspace cleanup failed", "[see recorded recovery path]", diagnostics)),
        (Err(primary), Ok(())) => Err(primary),
        (Ok(path), Err(error)) => {
            let path = installation.redact(&path.to_string_lossy(), &[]);
            Err(Error::new(format!("Restoration completed but workspace cleanup failed: {error}; recovery={path}")))
        }
        (Ok(path), Ok(())) => Ok(path),
    }
}

#[cfg(test)]
#[path = "restore_tests.rs"]
mod tests;
