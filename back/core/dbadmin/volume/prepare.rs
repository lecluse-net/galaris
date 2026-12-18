//! Prepare a mounted data root without following links or changing existing
//! descendants recursively. Use file descriptors throughout ownership changes.
use std::{
    env,
    fs::{self, File, OpenOptions},
    io,
    os::{
        fd::AsRawFd,
        unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    },
    path::{Path, PathBuf},
};
type Owner = (u32, u32);

fn directory(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY)
        .open(path)
}

fn child(parent: &File, leaf: &str) -> PathBuf {
    Path::new("/proc/self/fd")
        .join(parent.as_raw_fd().to_string())
        .join(leaf)
}

fn chown(file: &File, (uid, gid): Owner) -> io::Result<()> {
    // SAFETY: file owns the descriptor for this call. No path is reopened.
    if unsafe { libc::fchown(file.as_raw_fd(), uid, gid) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn ensure(parent: &File, leaf: &str, owner: Option<Owner>) -> io::Result<File> {
    let path = child(parent, leaf);
    let created = match fs::create_dir(&path) {
        Ok(()) => true,
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => false,
        Err(e) => return Err(e),
    };
    let dir = directory(&path)?;
    if created && let Some(owner) = owner {
        chown(&dir, owner)?;
    }
    Ok(dir)
}

// Existing source installations only need this new directory. Never initialize
// any missing user stores or follow a redirected directory during an upgrade.
fn prepare_runs(data: &File, owner: Owner) -> io::Result<()> {
    let path = child(data, "runs");
    let created = match fs::DirBuilder::new().mode(0o700).create(&path) {
        Ok(()) => true,
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => false,
        Err(e) => return Err(e),
    };
    let runs = directory(&path)?;
    let metadata = runs.metadata()?;
    if (metadata.uid(), metadata.gid()) != owner {
        if !created {
            return Err(io::Error::other("Unexpected run storage owner"));
        }
        chown(&runs, owner)?;
    }
    if metadata.mode() & 0o7777 != 0o700 {
        runs.set_permissions(fs::Permissions::from_mode(0o700))?;
    }
    if created {
        runs.sync_all()?;
        data.sync_all()?;
    }
    Ok(())
}

pub(super) enum Mode {
    Fresh,
    Runs,
    Python,
}

fn prepare(root: &Path, catalogue: &str, owner: Owner, python: bool) -> io::Result<()> {
    let data = directory(root)?;
    // Both supported Python installers created these before the API started.
    // Never initialize a replacement volume or claim an existing user's files.
    if python {
        directory(&child(&data, ".galaris-volume"))?;
        directory(&child(&data, "files"))?;
        let root = data.metadata()?;
        if (root.uid(), root.gid()) != owner {
            return Err(io::Error::other("Unexpected Python application data owner"));
        }
    }
    // Reject unsafe fixed roots even when the catalogue has been relocated.
    for name in [
        "memory",
        "files",
        "chat",
        "runs",
        "skills",
        "thumbnails",
        "service-catalog",
        "plugins",
        "plugins/catalog",
        ".galaris-volume",
    ] {
        match fs::symlink_metadata(child(&data, name)) {
            Ok(meta) if !meta.is_dir() => return Err(io::Error::other("Unsafe data directory")),
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => (),
        }
    }
    let mut parent = data.try_clone()?;
    for part in catalogue.strip_prefix("/data/").unwrap().split('/') {
        parent = ensure(&parent, part, Some(owner))?;
    }
    // Keep an otherwise empty volume from being populated by an executor.
    ensure(&data, ".galaris-volume", None)?;
    prepare_runs(&data, owner)?;
    let chat = ensure(&data, "chat", Some(owner))?;
    let path = child(&chat, ".capacity.lock");
    match OpenOptions::new()
        .write(true)
        .mode(0o600)
        .create_new(true)
        .open(&path)
    {
        Ok(file) => chown(&file, owner)?,
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            if !fs::symlink_metadata(&path)?.is_file() {
                return Err(io::Error::other("Invalid Chat capacity lock"));
            }
        }
        Err(error) => return Err(error),
    }
    for name in ["memory", "files", "skills", "thumbnails", "service-catalog"] {
        let dir = ensure(&data, name, None)?;
        if !python {
            chown(&dir, owner)?;
        }
    }
    if python {
        return Ok(());
    }
    chown(&chat, owner)?;
    chown(&parent, owner)?;
    chown(&data, owner)
}

pub(super) fn run(mode: Mode) -> Result<(), String> {
    let owner = super::identity(
        &env::var("GALARIS_VOLUME_OWNER").map_err(|_| "Missing application data owner")?,
    )?;
    let catalogue =
        env::var("PLUGIN_CATALOG_DIRECTORY").unwrap_or_else(|_| super::CATALOGUE.into());
    super::validate_catalogue(&catalogue)?;
    let root = Path::new("/data");
    if matches!(mode, Mode::Runs) {
        directory(root).and_then(|data| {
            directory(&child(&data, "chat"))?;
            prepare_runs(&data, owner)
        })
    } else {
        prepare(root, &catalogue, owner, matches!(mode, Mode::Python))
    }
    .map_err(|e| format!("Cannot prepare application data directories: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn python_upgrade_requires_the_original_files_and_preserves_owned_directories() {
        let base = env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        fs::create_dir(&base).unwrap();
        let meta = fs::metadata(&base).unwrap();
        let init = || {
            prepare(
                &base,
                super::super::CATALOGUE,
                (meta.uid(), meta.gid()),
                true,
            )
        };
        assert!(init().is_err());
        fs::create_dir(base.join(".galaris-volume")).unwrap();
        assert!(init().is_err());
        assert!(!base.join("files").exists());
        fs::create_dir(base.join("files")).unwrap();
        fs::write(base.join("files/example"), "synthetic").unwrap();
        init().unwrap();
        let lock = fs::metadata(base.join("chat/.capacity.lock")).unwrap();
        init().unwrap();
        assert_eq!(
            lock.ino(),
            fs::metadata(base.join("chat/.capacity.lock"))
                .unwrap()
                .ino()
        );
        assert_eq!(fs::read(base.join("files/example")).unwrap(), b"synthetic");
        assert_eq!(
            fs::metadata(base.join("runs")).unwrap().mode() & 0o777,
            0o700
        );
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn data_roots_are_idempotent_and_reject_links() {
        let base = env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        fs::create_dir(&base).unwrap();
        let owner = fs::metadata(&base).unwrap();
        let init = || {
            prepare(
                &base,
                super::super::CATALOGUE,
                (owner.uid(), owner.gid()),
                false,
            )
        };
        init().unwrap();
        let lock = base.join("chat/.capacity.lock");
        let runs = base.join("runs");
        assert_eq!(fs::metadata(&runs).unwrap().mode() & 0o777, 0o700);
        fs::write(runs.join("retained"), "private").unwrap();
        let before = fs::metadata(&lock).unwrap();
        init().unwrap();
        assert_eq!(
            fs::read_to_string(runs.join("retained")).unwrap(),
            "private"
        );
        fs::rename(&runs, base.join("displaced")).unwrap();
        symlink("displaced", &runs).unwrap();
        assert!(init().is_err());
        fs::remove_file(&runs).unwrap();
        prepare_runs(&directory(&base).unwrap(), (owner.uid(), owner.gid())).unwrap();
        let after = fs::metadata(&lock).unwrap();
        assert_eq!(before.ino(), after.ino());
        assert_eq!(after.mode() & 0o777, 0o600);
        fs::remove_file(&lock).unwrap();
        symlink("other", &lock).unwrap();
        assert!(init().is_err());
        fs::remove_file(&lock).unwrap();
        fs::remove_dir(base.join("files")).unwrap();
        symlink("memory", base.join("files")).unwrap();
        assert!(init().is_err());
        fs::remove_dir_all(&base).unwrap();
    }
}
