use super::*;
use std::ffi::OsString;

fn identifier(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}
fn literal(name: &str) -> String {
    format!("E'{}'", name.replace('\\', "\\\\").replace('\'', "''"))
}

struct Swap<'a> {
    ctx: &'a Context,
    work: PathBuf,
    staged: String,
    previous: String,
    moved_old: Vec<OsString>,
    moved_new: Vec<OsString>,
    created: bool,
    fenced: bool,
}

impl Context {
    pub(super) fn restore(&self, archive: &Path) -> Result<()> {
        check(
            !parent(archive)
                .canonicalize()?
                .starts_with(self.data.canonicalize()?),
            "Backup archives must be stored outside /data",
        )?;
        check(
            !matches!(
                self.postgres.database.as_str(),
                "postgres" | "template0" | "template1"
            ),
            "Refusing to replace a PostgreSQL maintenance database",
        )?;
        let id = Uuid::new_v4().simple();
        let recovery = parent(archive).join(format!("before-restore-{id}.tar.gz"));
        let mut swap = Swap {
            ctx: self,
            work: self.data.join(format!(".galaris-restore-{id}")),
            staged: format!("galaris_restore_{id}"),
            previous: format!("galaris_previous_{id}"),
            moved_old: Vec::new(),
            moved_new: Vec::new(),
            created: false,
            fenced: false,
        };
        workspace(parent(archive), "restore", |dir| {
            self.verify(archive, dir)?;
            fs::remove_dir_all(dir.join("data"))?;
            // This must succeed before creating even the temporary database.
            self.save(&recovery)?;
            eprintln!("Recovery archive: {}", recovery.display());
            self.postgres.sql(&format!(
                "CREATE DATABASE {} TEMPLATE template0",
                identifier(&swap.staged)
            ))?;
            let result = swap.replace(dir);
            if result.is_err()
                && let Err(error) = swap.rollback()
            {
                eprintln!(
                    "Restoration rollback failed: {}. Recovery archive: {}",
                    self.postgres.redact(&error.to_string()),
                    recovery.display()
                );
                // Both database names and the swap directory may be needed
                // to recover manually. Never discard them after failed rollback.
                return result;
            }
            if let Err(error) = swap.cleanup(result.is_ok()) {
                eprintln!(
                    "Restoration cleanup failed: {}. Recovery archive: {}",
                    self.postgres.redact(&error.to_string()),
                    recovery.display()
                );
                if result.is_ok() {
                    return Err(failure(format!(
                        "Restoration completed but cleanup failed. Recovery archive: {}",
                        recovery.display()
                    )));
                }
            }
            result
        })
    }
}

impl Swap<'_> {
    fn replace(&mut self, dir: &Path) -> Result<()> {
        let pg = &self.ctx.postgres;
        pg.import(&self.staged, &dir.join("database.dump"))?;
        fs::DirBuilder::new().mode(0o700).create(&self.work)?;
        self.created = true;
        let old = self.work.join("old");
        let new = self.work.join("new");
        fs::create_dir(&old)?;
        archive::extract(&dir.join("data.tar"), &new, self.ctx.include_files)?;
        provision_legacy_runs(&self.ctx.data, &new)?;
        // Full archives swap files with the rest of the tree. Partial restores
        // leave that directory (possibly its own mount) in place.
        for child in names(&self.ctx.data)? {
            if (!self.ctx.include_files && child == "files") || Some(child.as_os_str()) == self.work.file_name() {
                continue;
            }
            fs::rename(self.ctx.data.join(&child), old.join(&child))?;
            self.moved_old.push(child);
        }
        for child in names(&new)? {
            check(
                Some(child.as_os_str()) != self.work.file_name(),
                "Backup conflicts with restore workspace",
            )?;
            fs::rename(new.join(&child), self.ctx.data.join(&child))?;
            self.moved_new.push(child);
        }
        self.fenced = true;
        pg.sql(&format!(
            "ALTER DATABASE {} ALLOW_CONNECTIONS false",
            identifier(&pg.database)
        ))?;
        pg.sql(&format!("SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE datname={} AND pid<>pg_backend_pid()",literal(&pg.database)))?;
        self.exchange(&self.previous, &self.staged)
    }

    fn exchange(&self, aside: &str, incoming: &str) -> Result<()> {
        let pg = &self.ctx.postgres;
        let original = identifier(&pg.database);
        pg.sql(&format!(
            "BEGIN; ALTER DATABASE {original} RENAME TO {}; ALTER DATABASE {} RENAME TO {original}; COMMIT",
            identifier(aside),identifier(incoming)))?;
        Ok(())
    }

    fn rollback(&self) -> Result<()> {
        let pg = &self.ctx.postgres;
        if self.fenced {
            // A lost COMMIT response is ambiguous. Inspect PostgreSQL before
            // reversing any file move or dropping either database.
            match pg
                .sql(&format!(
                    "SELECT EXISTS(SELECT 1 FROM pg_database WHERE datname={})",
                    literal(&self.previous)
                ))?
                .as_str()
            {
                "t" => self.exchange(&self.staged, &self.previous)?,
                "f" => {}
                _ => return Err(failure("Uncertain database swap outcome")),
            }
        }
        for name in self.moved_new.iter().rev() {
            fs::rename(self.ctx.data.join(name), self.work.join("new").join(name))?;
        }
        for name in self.moved_old.iter().rev() {
            fs::rename(self.work.join("old").join(name), self.ctx.data.join(name))?;
        }
        if self.fenced {
            pg.sql(&format!(
                "ALTER DATABASE {} ALLOW_CONNECTIONS true",
                identifier(&pg.database)
            ))?;
        }
        Ok(())
    }

    fn cleanup(&self, success: bool) -> Result<()> {
        let disposable = if success {
            &self.previous
        } else {
            &self.staged
        };
        self.ctx.postgres.sql(&format!(
            "DROP DATABASE IF EXISTS {}",
            identifier(disposable)
        ))?;
        if self.created {
            fs::remove_dir_all(&self.work)?;
        }
        Ok(())
    }
}

// Archives written before file-backed executions have no runs directory.
// Retain the installed mount's owner, but never mix in newer run content.
fn provision_legacy_runs(current: &Path, staged: &Path) -> Result<()> {
    let runs = staged.join("runs");
    if runs.try_exists()? {
        return Ok(());
    }
    let meta = match fs::symlink_metadata(current.join("runs")) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    check(meta.is_dir(), "Unsafe installed run storage")?;
    fs::DirBuilder::new().mode(0o700).create(&runs)?;
    std::os::unix::fs::chown(runs, Some(meta.uid()), Some(meta.gid()))
}

#[test]
fn legacy_restore_keeps_private_mount_without_later_executions() -> Result<()> {
    workspace(&env::temp_dir(), "legacy", |root| {
        let staged = root.join("staged");
        fs::create_dir(&staged)?;
        fs::create_dir(root.join("runs"))?;
        fs::write(root.join("runs/newer"), "retired")?;
        provision_legacy_runs(root, &staged)?;
        let runs = staged.join("runs");
        let meta = runs.metadata()?;
        assert_eq!(meta.mode() & 0o777, 0o700);
        assert_eq!(meta.uid(), root.join("runs").metadata()?.uid());
        assert_eq!(fs::read_dir(runs)?.count(), 0);
        Ok(())
    })
}

fn names(root: &Path) -> Result<Vec<OsString>> {
    let mut names = fs::read_dir(root)?
        .map(|e| e.map(|e| e.file_name()))
        .collect::<Result<Vec<_>>>()?;
    names.sort_unstable();
    Ok(names)
}
