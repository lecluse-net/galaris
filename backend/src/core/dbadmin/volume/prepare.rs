//! Prepare a mounted data root without following links or changing existing
//! descendants recursively. Use file descriptors throughout ownership changes.
use std::{
    env,
    fs::{self, File, OpenOptions},
    io,
    os::{fd::AsRawFd, unix::fs::OpenOptionsExt},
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

fn prepare(root: &Path, catalogue: &str, owner: Owner) -> io::Result<()> {
    let data = directory(root)?;
    // Reject unsafe fixed roots even when the catalogue has been relocated.
    for name in [
        "memory",
        "files",
        "chat",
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
        chown(&ensure(&data, name, None)?, owner)?;
    }
    chown(&chat, owner)?;
    chown(&parent, owner)?;
    chown(&data, owner)
}

pub(super) fn run() -> Result<(), String> {
    let owner = super::identity(
        &env::var("GALARIS_VOLUME_OWNER").map_err(|_| "Missing application data owner")?,
    )?;
    let catalogue =
        env::var("PLUGIN_CATALOG_DIRECTORY").unwrap_or_else(|_| super::CATALOGUE.into());
    super::validate_catalogue(&catalogue)?;
    prepare(Path::new("/data"), &catalogue, owner)
        .map_err(|e| format!("Cannot prepare application data directories: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{MetadataExt, symlink};
    #[test]
    fn data_roots_are_idempotent_and_reject_links() {
        let base = env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        fs::create_dir(&base).unwrap();
        let owner = fs::metadata(&base).unwrap();
        let init = || prepare(&base, super::super::CATALOGUE, (owner.uid(), owner.gid()));
        init().unwrap();
        let lock = base.join("chat/.capacity.lock");
        let before = fs::metadata(&lock).unwrap();
        init().unwrap();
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
