use super::*;
use std::{
    ffi::OsString,
    os::unix::ffi::{OsStrExt, OsStringExt},
};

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

const STATE: &str = "/restore-state";

fn lock_state() -> Result<Option<File>> {
    if !Path::new(STATE).try_exists()? {
        // Direct CLI rehearsals may not have a host maintenance directory.
        return Ok(None);
    }
    let file = File::open(STATE)?;
    file.try_lock()
        .map_err(|_| failure("Another restore is active"))?;
    Ok(Some(file))
}

fn sync_tree(root: &Path) -> Result<()> {
    use std::os::fd::AsRawFd;
    let file = File::open(root)?;
    // SAFETY: the live directory descriptor belongs to this filesystem.
    if unsafe { libc::syncfs(file.as_raw_fd()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

impl Context {
    pub(super) fn check_restore_access(&self) -> Result<()> {
        check(
            !matches!(
                self.postgres.database.as_str(),
                "postgres" | "template0" | "template1"
            ),
            "Refusing to replace a PostgreSQL maintenance database",
        )?;
        let rights = self.postgres.sql(&format!(
            "SELECT d.datallowconn AND (r.rolsuper OR (r.rolcreatedb AND pg_has_role(r.oid, d.datdba, 'USAGE')))
             FROM pg_catalog.pg_database d CROSS JOIN pg_catalog.pg_roles r
             WHERE r.rolname=current_user AND d.datname={}",
            literal(&self.postgres.database)
        ))?;
        check(
            rights == "t",
            "Restore requires an accessible target, database ownership and CREATEDB",
        )
    }

    pub(super) fn recover(&self, archive: &Path) -> Result<()> {
        let state = lock_state()?.ok_or_else(|| failure("Missing restore state directory"))?;
        let record: Value = serde_json::from_reader(File::open(Path::new(STATE).join("pending"))?)?;
        let id = Uuid::parse_str(record["id"].as_str().unwrap_or_default())
            .map_err(|_| failure("Invalid restore identifier"))?
            .simple();
        let mut swap = Swap::new(self, id);
        check(
            record["root"] == self.data.metadata()?.ino()
                && record["archive"] == archive.metadata()?.ino()
                && record["endpoint"] == self.postgres.endpoint()
                && record["database"] == self.postgres.database
                && record["image"] == env::var("GALARIS_BACKUP_IMAGE").unwrap_or_default(),
            "Installed storage, database or image changed during recovery",
        )?;
        let ids = swap.database_ids()?;
        let original = record["ids"][0]
            .as_u64()
            .ok_or_else(|| failure("Missing original database"))?;
        let incoming = record["ids"][1]
            .as_u64()
            .ok_or_else(|| failure("Missing incoming database"))?;
        let scratch_id = Uuid::parse_str(record["scratch"].as_str().unwrap_or_default())
            .map_err(|_| failure("Invalid restore scratch directory"))?
            .simple();
        let scratch = parent(archive).join(format!(".galaris-restore-{scratch_id}"));
        if scratch.try_exists()? {
            let meta = fs::symlink_metadata(&scratch)?;
            check(
                meta.is_dir() && record["scratch_inode"] == meta.ino(),
                "Restore scratch directory changed",
            )?;
            fs::remove_dir_all(scratch)?;
        }
        let committed = ids == json!([incoming, null, original]);
        let finished = record["finished"].as_bool();
        let committed =
            committed || (finished == Some(true) && ids == json!([incoming, null, null]));
        check(
            committed
                || ids == json!([original, incoming, null])
                || (finished == Some(false) && ids == json!([original, null, null])),
            "Unexpected database identities during recovery",
        )?;
        check(
            finished.is_none_or(|done| done == committed),
            "Inconsistent restore outcome",
        )?;
        swap.created = swap.work.try_exists()?;
        check(
            (finished.is_some() && !swap.created)
                || (fs::symlink_metadata(&swap.work)?.is_dir()
                    && record["work"] == swap.work.metadata()?.ino()),
            "Missing or changed restore workspace",
        )?;
        if !committed && finished.is_none() && record["incoming"] != Value::Null {
            // Every incoming item was in new/ before the first move. A missing
            // entry therefore identifies a completed move even after SIGKILL.
            for item in record["incoming"]
                .as_array()
                .ok_or_else(|| failure("Missing incoming names"))?
            {
                let name = OsString::from_vec(
                    hex::decode(item.as_str().unwrap_or_default())
                        .map_err(|_| failure("Invalid restore name"))?,
                );
                check(
                    Path::new(&name).file_name() == Some(name.as_os_str()),
                    "Unsafe restore name",
                )?;
                let source = swap.work.join("new").join(&name);
                if !source.is_symlink() && !source.try_exists()? {
                    swap.moved_new.push(name);
                }
            }
            swap.moved_old = names(&swap.work.join("old"))?;
            swap.fenced = true;
            swap.rollback()?;
        }
        swap.finish(Some(&state), committed)?;
        if committed {
            eprintln!("Recovered the committed database and files.");
            Ok(())
        } else {
            Err(failure(
                "Recovered the original database and files. Repeat make restore to import the backup",
            ))
        }
    }
}

impl<'a> Swap<'a> {
    fn new(ctx: &'a Context, id: uuid::fmt::Simple) -> Self {
        Self {
            ctx,
            work: ctx.data.join(format!(".galaris-restore-{id}")),
            staged: format!("galaris_restore_{id}"),
            previous: format!("galaris_previous_{id}"),
            moved_old: Vec::new(),
            moved_new: Vec::new(),
            created: false,
            fenced: false,
        }
    }

    fn database_ids(&self) -> Result<Value> {
        let query = format!(
            "SELECT json_build_array((SELECT oid::bigint FROM pg_database WHERE datname={}),
                (SELECT oid::bigint FROM pg_database WHERE datname={}),
                (SELECT oid::bigint FROM pg_database WHERE datname={}))",
            literal(&self.ctx.postgres.database),
            literal(&self.staged),
            literal(&self.previous)
        );
        Ok(serde_json::from_str(&self.ctx.postgres.sql(&query)?)?)
    }

    fn publish(
        &self,
        state: &File,
        archive: &Path,
        dir: &Path,
        incoming: Option<&[OsString]>,
    ) -> Result<()> {
        let ids = self.database_ids()?;
        check(
            ids[0].is_number() && ids[1].is_number() && ids[2].is_null(),
            "Unexpected database identities",
        )?;
        let record = json!({
            "id": self.staged.trim_start_matches("galaris_restore_"),
            "ids": ids, "database": self.ctx.postgres.database,
            "root": self.ctx.data.metadata()?.ino(),
            "image": env::var("GALARIS_BACKUP_IMAGE").unwrap_or_default(),
            "endpoint": self.ctx.postgres.endpoint(),
            "archive": archive.metadata()?.ino(),
            "scratch": dir.file_name().and_then(|s| s.to_str()).and_then(|s| s.strip_prefix(".galaris-restore-")),
            "scratch_inode": dir.metadata()?.ino(),
            "work": self.work.metadata()?.ino(),
            "incoming": incoming.map(|items| items.iter().map(|name| hex::encode(name.as_bytes())).collect::<Vec<_>>()),
        });
        Self::write_record(state, &record)
    }

    fn write_record(state: &File, record: &Value) -> Result<()> {
        let draft = Path::new(STATE).join("draft");
        if draft.try_exists()? {
            fs::remove_file(&draft)?;
        }
        let file = File::create_new(&draft)?;
        serde_json::to_writer(&file, &record)?;
        file.sync_all()?;
        fs::rename(draft, Path::new(STATE).join("pending"))?;
        state.sync_all()
    }

    fn finish(&self, state: Option<&File>, success: bool) -> Result<()> {
        let pending = Path::new(STATE).join("pending");
        if let Some(state) = state
            && pending.try_exists()?
        {
            sync_tree(&self.ctx.data)?;
            let mut record: Value = serde_json::from_reader(File::open(&pending)?)?;
            record["finished"] = json!(success);
            Self::write_record(state, &record)?;
            self.cleanup(success)?;
            sync_tree(&self.ctx.data)?;
            fs::remove_file(pending)?;
            return state.sync_all();
        }
        self.cleanup(success)
    }
}

impl Context {
    pub(super) fn restore(&self, archive: &Path) -> Result<()> {
        check(
            !parent(archive)
                .canonicalize()?
                .starts_with(self.data.canonicalize()?),
            "Backup archives must be stored outside /data",
        )?;
        let state = lock_state()?;
        check(
            !Path::new(STATE).join("pending").try_exists()?,
            "Restore recovery required",
        )?;
        self.check_restore_access()?;
        let id = Uuid::new_v4().simple();
        let recovery = parent(archive).join(format!("before-restore-{id}.tar.gz"));
        let mut swap = Swap::new(self, id);
        workspace(parent(archive), "restore", |dir| {
            let verified = self.verify(archive, dir)?;
            // This must succeed before creating even the temporary database.
            self.save(&recovery)?;
            eprintln!("Recovery archive: {}", recovery.display());
            self.postgres.sql(&format!(
                "CREATE DATABASE {} TEMPLATE template0",
                identifier(&swap.staged)
            ))?;
            let result = swap.replace(archive, dir, state.as_ref(), verified);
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
            if let Err(error) = swap.finish(state.as_ref(), result.is_ok()) {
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
    fn replace(
        &mut self,
        archive: &Path,
        dir: &Path,
        state: Option<&File>,
        verified: archive::Verified,
    ) -> Result<()> {
        let pg = &self.ctx.postgres;
        fs::DirBuilder::new().mode(0o700).create(&self.work)?;
        self.created = true;
        let old = self.work.join("old");
        let new = self.work.join("new");
        fs::create_dir(&old)?;
        if let Some(state) = state {
            sync_tree(&self.ctx.data)?;
            self.publish(state, archive, dir, None)?;
        }
        pg.import(&self.staged, &dir.join("database.dump"))?;
        verified.extract(archive, &new, self.ctx.include_files)?;
        provision_legacy_runs(&self.ctx.data, &new)?;
        let incoming = names(&new)?;
        sync_tree(&self.ctx.data)?;
        if let Some(state) = state {
            self.publish(state, archive, dir, Some(&incoming))?;
        }
        // Full archives swap files with the rest of the tree. Partial restores
        // leave that directory (possibly its own mount) in place.
        for child in names(&self.ctx.data)? {
            if (!self.ctx.include_files && child == "files")
                || Some(child.as_os_str()) == self.work.file_name()
            {
                continue;
            }
            fs::rename(self.ctx.data.join(&child), old.join(&child))?;
            self.moved_old.push(child);
        }
        for child in incoming {
            check(
                Some(child.as_os_str()) != self.work.file_name(),
                "Backup conflicts with restore workspace",
            )?;
            fs::rename(new.join(&child), self.ctx.data.join(&child))?;
            self.moved_new.push(child);
        }
        sync_tree(&self.ctx.data)?;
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
            let dest = self.ctx.data.join(name);
            check(
                !dest.is_symlink() && !dest.try_exists()?,
                "Conflicting file during restore recovery",
            )?;
            fs::rename(self.work.join("old").join(name), dest)?;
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
