use std::io::Write;
use std::os::unix::fs::DirBuilderExt;

use uuid::Uuid;

use super::*;
use super::{
    Error, Library, MAX_EXPANDED, MAX_FILE_COUNT, MAX_UPLOAD, Package, check_relative,
    open_beneath, system, valid_code,
};
use crate::app::skill::archives::Files;

/// A pending package replacement holds the previous directory until the catalogue
/// transaction has committed. Dropping the change rolls back the directory move.
pub(in crate::app::skill) struct Change {
    root: File,
    staging: File,
    code: String,
    stage: String,
    action: Action,
}

enum Action {
    Staged,
    Inserted,
    Exchanged,
    Removed,
    Committed,
    Uncertain,
}

impl Change {
    pub fn commit(mut self) {
        self.action = Action::Committed;
    }

    pub fn keep_for_recovery(mut self) {
        tracing::error!(code = %self.code, staging = %self.stage, "Skill package commit outcome uncertain; staged files retained");
        self.action = Action::Uncertain;
    }

    fn stage_path(&self) -> PathBuf {
        PathBuf::from(format!("/proc/self/fd/{}", self.staging.as_raw_fd())).join(&self.stage)
    }

    pub(super) fn rename(
        source: &File,
        source_code: &str,
        target: &File,
        target_code: &str,
        flags: libc::c_uint,
    ) -> Result<(), Error> {
        let source_code =
            CString::new(source_code).map_err(|_| Error::Invalid("Nom de répertoire invalide"))?;
        let target_code =
            CString::new(target_code).map_err(|_| Error::Invalid("Nom de répertoire invalide"))?;
        // SAFETY: descriptors are live, and both C strings outlive renameat2.
        let result = unsafe {
            libc::syscall(
                libc::SYS_renameat2,
                source.as_raw_fd(),
                source_code.as_ptr(),
                target.as_raw_fd(),
                target_code.as_ptr(),
                flags,
            )
        };
        if result == 0 {
            return Ok(());
        }
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(libc::EEXIST) {
            return Err(Error::Conflict("Une compétence utilise déjà ce code"));
        }
        Err(error.into())
    }

    fn sync_parent(&self) -> Result<(), Error> {
        self.root.sync_all()?;
        self.staging.sync_all()?;
        Ok(())
    }
}

impl Drop for Change {
    fn drop(&mut self) {
        let result = match self.action {
            Action::Uncertain => return,
            Action::Staged | Action::Committed => Ok(()),
            Action::Inserted | Action::Removed => {
                let (from, from_name, to, to_name) = match self.action {
                    Action::Inserted => (
                        &self.root,
                        self.code.as_str(),
                        &self.staging,
                        self.stage.as_str(),
                    ),
                    _ => (
                        &self.staging,
                        self.stage.as_str(),
                        &self.root,
                        self.code.as_str(),
                    ),
                };
                Self::rename(from, from_name, to, to_name, libc::RENAME_NOREPLACE)
            }
            Action::Exchanged => Self::rename(
                &self.root,
                &self.code,
                &self.staging,
                &self.stage,
                libc::RENAME_EXCHANGE,
            ),
        };
        if let Err(error) = result.and_then(|_| self.sync_parent()) {
            // Do not discard the staged previous bytes if their restore failed.
            tracing::error!(code = %self.code, staging = %self.stage, ?error, "Skill package rollback could not finish");
            return;
        }
        if let Err(error) = fs::remove_dir_all(self.stage_path())
            && error.kind() != io::ErrorKind::NotFound
        {
            tracing::warn!(code = %self.code, staging = %self.stage, kind = ?error.kind(), "Skill package staging cleanup failed");
        }
    }
}

pub(super) fn directory_at(path: &Path) -> Result<File, Error> {
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(path)
        .map_err(Error::from)
}

pub(super) fn ensure_child(parent: &File, child: &str) -> Result<File, Error> {
    let c_child = CString::new(child).map_err(|_| Error::Invalid("Nom de répertoire invalide"))?;
    // SAFETY: valid descriptor and C string, writable only within the configured directory.
    let result = unsafe { libc::mkdirat(parent.as_raw_fd(), c_child.as_ptr(), 0o700) };
    if result < 0 {
        let error = io::Error::last_os_error();
        if error.raw_os_error() != Some(libc::EEXIST) {
            return Err(error.into());
        }
    }
    open_beneath(parent, child, true)
}

impl Library {
    fn staged(&self, code: &str, owner: Option<i32>) -> Result<Change, Error> {
        if !valid_code(code) || owner.is_some_and(|id| id <= 0) {
            return Err(Error::Invalid("Identité de compétence invalide"));
        }
        if owner.is_none() && (code == "personnal" || system(code)) {
            return Err(Error::Invalid(
                "Ce code est réservé à une compétence système",
            ));
        }
        if !self.installed.exists() {
            match fs::DirBuilder::new().mode(0o700).create(&self.installed) {
                Ok(()) => (),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
                Err(error) => return Err(error.into()),
            }
        }
        let library = directory_at(&self.installed)?;
        let staging = ensure_child(&library, ".staging")?;
        let root = match owner {
            Some(owner) => ensure_child(&ensure_child(&library, ".personal")?, &owner.to_string())?,
            None => library,
        };
        Ok(Change {
            root,
            staging,
            code: code.into(),
            stage: format!("rust-{}", Uuid::new_v4()),
            action: Action::Staged,
        })
    }

    pub(in crate::app::skill) fn publish(
        &self,
        code: &str,
        owner: Option<i32>,
        files: Files,
        replace: bool,
    ) -> Result<Change, Error> {
        let bytes = files
            .values()
            .fold(0_u64, |sum, data| sum.saturating_add(data.len() as u64));
        if files.len() > MAX_FILE_COUNT
            || bytes > MAX_EXPANDED
            || files
                .get("SKILL.md")
                .is_none_or(|markdown| markdown.len() as u64 > MAX_UPLOAD)
        {
            return Err(Error::Invalid(
                "La compétence dépasse les limites de stockage",
            ));
        }
        let mut change = self.staged(code, owner)?;
        let stage = change.stage_path();
        fs::DirBuilder::new().mode(0o700).create(&stage)?;
        for (path, data) in files {
            check_relative(&path)?;
            let target = stage.join(path);
            fs::create_dir_all(
                target
                    .parent()
                    .ok_or(Error::Invalid("Chemin de fichier invalide"))?,
            )?;
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(target)?;
            file.write_all(&data)?;
            file.sync_all()?;
        }
        directory_at(&stage)?.sync_all()?;
        match open_beneath(&change.root, code, true) {
            Ok(_) if replace => {
                Change::rename(
                    &change.staging,
                    &change.stage,
                    &change.root,
                    code,
                    libc::RENAME_EXCHANGE,
                )?;
                change.action = Action::Exchanged;
            }
            Ok(_) => return Err(Error::Conflict("Une compétence utilise déjà ce code")),
            Err(Error::Missing) => {
                Change::rename(
                    &change.staging,
                    &change.stage,
                    &change.root,
                    code,
                    libc::RENAME_NOREPLACE,
                )?;
                change.action = Action::Inserted;
            }
            Err(error) => return Err(error),
        }
        change.sync_parent()?;
        Ok(change)
    }

    pub(in crate::app::skill) fn remove(
        &self,
        code: &str,
        owner: Option<i32>,
    ) -> Result<Option<Change>, Error> {
        match self.package(code, owner) {
            Ok(_) => (),
            Err(Error::Missing) => return Ok(None),
            Err(error) => return Err(error),
        }
        let mut change = self.staged(code, owner)?;
        Change::rename(
            &change.root,
            code,
            &change.staging,
            &change.stage,
            libc::RENAME_NOREPLACE,
        )?;
        change.action = Action::Removed;
        change.sync_parent()?;
        Ok(Some(change))
    }
}

impl Package {
    pub(in crate::app::skill) fn snapshot(&self) -> Result<Files, Error> {
        let mut files = Files::new();
        let mut remaining = MAX_EXPANDED;
        for file in self.list()? {
            let content = self.read_limit(&file.path, remaining)?;
            remaining -= content.len() as u64;
            files.insert(file.path, content);
        }
        Ok(files)
    }
}
