use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

const MARKER: &str = ".store-uuid";
const INVALID_VOLUME: &str = "Invalid managed file volume identity";
const WRONG_VOLUME: &str = "Managed file volume missing or replaced; restore its original mount";

fn io_failure(stage: &str, error: io::Error) -> String {
    format!("{stage}: {error}")
}

fn metadata(path: &Path) -> io::Result<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => Ok(Some(metadata)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

pub(super) fn canonical_uuid(value: &str) -> bool {
    value.len() == 36 && value.bytes().enumerate().all(|(index, byte)| {
        if matches!(index, 8 | 13 | 18 | 23) {
            byte == b'-'
        } else {
            matches!(byte, b'0'..=b'9' | b'a'..=b'f')
        }
    })
}

fn open_regular(path: &Path) -> io::Result<File> {
    let file = OpenOptions::new().read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("expected a regular file"));
    }
    Ok(file)
}

fn sync_directory(path: &Path) -> io::Result<()> {
    OpenOptions::new().read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(path)?.sync_all()
}

/// Read under the shared PostgreSQL volume lock. Never follow a replaced root or marker.
pub(super) fn marker_identity(root: &Path) -> Result<Option<String>, String> {
    if metadata(root).map_err(|error| io_failure("inspect managed file root", error))?
        .is_some_and(|entry| !entry.is_dir())
    {
        return Err(INVALID_VOLUME.into());
    }
    let marker = root.join(MARKER);
    let Some(entry) = metadata(&marker)
        .map_err(|error| io_failure("inspect managed file volume identity", error))?
    else {
        return Ok(None);
    };
    if !entry.is_file() || entry.len() > 128 {
        return Err(INVALID_VOLUME.into());
    }
    let mut contents = String::new();
    open_regular(&marker).and_then(|file| file.take(129).read_to_string(&mut contents))
        .map_err(|error| io_failure(INVALID_VOLUME, error))?;
    let identifier = contents.trim();
    if contents.len() > 128 || !canonical_uuid(identifier) {
        return Err(INVALID_VOLUME.into());
    }
    Ok(Some(identifier.to_owned()))
}

pub(super) fn verify_bound_root(root: &Path, expected: &str) -> Result<PathBuf, String> {
    if marker_identity(root)?.as_deref() != Some(expected) {
        return Err(WRONG_VOLUME.into());
    }
    root.canonicalize().map_err(|error| io_failure("resolve managed file root", error))
}

/// Publish without replacing a marker installed by another owner. A crash before commit
/// leaves a valid marker, which the next transaction can adopt.
pub(super) fn publish_identity(root: &Path, identifier: &str) -> Result<(), String> {
    fs::create_dir_all(root).map_err(|error| io_failure("create managed file root", error))?;
    let temporary = root.join(format!(".identity-{identifier}.part"));
    let output = OpenOptions::new().write(true).create_new(true).mode(0o600)
        .open(&temporary)
        .map_err(|error| io_failure("create managed file volume identity", error))?;
    let published = (|| {
        let mut output = output;
        output.write_all(identifier.as_bytes())?;
        output.sync_all()?;
        fs::hard_link(&temporary, root.join(MARKER))
    })();
    let removed = fs::remove_file(&temporary);
    published.and(removed).map_err(|error| io_failure("publish managed file volume identity", error))?;
    sync_identity(root)
}

/// A pre-existing marker may have been published by a transaction interrupted
/// before its final directory sync. Confirm durability before adopting it.
pub(super) fn sync_identity(root: &Path) -> Result<(), String> {
    open_regular(&root.join(MARKER)).and_then(|file| file.sync_all())
        .map_err(|error| io_failure("sync managed file volume identity", error))?;
    sync_directory(root).map_err(|error| io_failure("sync managed file root", error))?;
    if let Some(parent) = root.parent().filter(|path| !path.as_os_str().is_empty()) {
        sync_directory(parent).map_err(|error| io_failure("sync managed file root parent", error))?;
    }
    Ok(())
}

/// Return false if the bytes were already absent. Sync the containing directory
/// in both cases so a previous unlink interrupted before fsync can be completed.
pub(super) fn purge(
    root: &Path, id: &str, storage_key: &str, expected_size: i64, expected_hash: &str,
) -> Result<bool, String> {
    if !canonical_uuid(id) || storage_key != format!("{}/{}/{id}", &id[..2], &id[2..4]) {
        return Err("Invalid managed file key".into());
    }
    let mut paths = root.to_path_buf();
    for segment in [&id[..2], &id[2..4]] {
        paths.push(segment);
        match metadata(&paths).map_err(|error| io_failure("inspect managed file directory", error))? {
            None => return Ok(false),
            Some(entry) if entry.is_dir() => (),
            Some(_) => return Err("Managed file path escapes its root".into()),
        }
    }
    let path = paths.join(id);
    let removed = if let Some(entry) = metadata(&path)
        .map_err(|error| io_failure("inspect retired managed file", error))?
    {
        if !entry.is_file() {
            return Err("A managed file must be a regular file".into());
        }
        let mut file = open_regular(&path)
            .map_err(|error| io_failure("open retired managed file", error))?;
        let expected_size = u64::try_from(expected_size)
            .map_err(|_| "Invalid managed file size")?;
        let mut digest = Sha256::new();
        let mut reader = (&mut file).take(expected_size.saturating_add(1));
        let size = io::copy(&mut reader, &mut digest)
            .map_err(|error| io_failure("read retired managed file", error))?;
        if size != expected_size || format!("{:x}", digest.finalize()) != expected_hash {
            return Err("Retired managed file failed integrity verification".into());
        }
        fs::remove_file(&path).map_err(|error| io_failure("unlink retired managed file", error))?;
        true
    } else {
        false
    };
    sync_directory(&paths).map_err(|error| io_failure("sync retired managed file directory", error))?;
    Ok(removed)
}
