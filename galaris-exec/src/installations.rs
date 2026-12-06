//! Remove versions owned by a single Console without removing its retained sessions.

use crate::{IDENTITY_BYTES, IDENTITY_TAG, editor_runtime, editor_transport};
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::time::{Duration, Instant};
use uuid::Uuid;

fn marker(directory: &Path, name: &str) -> io::Result<Option<String>> {
    let path = directory.join(name);
    match fs::symlink_metadata(&path) {
        Ok(info) => {
            if !info.is_file()
                || info.uid() != unsafe { libc::geteuid() }
                || info.mode() & 0o077 != 0
                || info.len() > 37
            {
                return Err(io::Error::other(
                    "The galaris-exec release marker is invalid",
                ));
            }
            Ok(Some(fs::read_to_string(path)?.trim().to_owned()))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

pub fn require_active(directory: &Path, installation: &str) -> io::Result<()> {
    if marker(directory, "active-release")?.as_deref() == Some(installation) {
        return Ok(());
    }
    Err(io::Error::new(
        io::ErrorKind::PermissionDenied,
        "The galaris-exec installation is not active",
    ))
}

pub fn activate(installation: &str, connection: &str, stop_editors: bool) -> io::Result<()> {
    let (_, directory, _) = editor_runtime::release(installation, connection)?;
    // Keep new editors and heartbeats out while existing supervisors release
    // their shared installation locks. Other Console work is never stopped.
    let _registry = editor_runtime::lock(&directory, "editor-registry.lock")?;
    if marker(&directory, "active-release")?.as_deref() == Some(installation) {
        if marker(&directory, "pending-release")?.as_deref() == Some(installation) {
            fs::remove_file(directory.join("pending-release"))?;
            File::open(directory)?.sync_all()?;
        }
        return Ok(());
    }
    if marker(&directory, "pending-release")?.as_deref() != Some(installation) {
        return require_active(&directory, installation);
    }
    if stop_editors {
        editor_runtime::stop_editors(&directory)?;
    }
    // The SSH proxy can still be closing its channel after its editor has
    // exited. Wait briefly for that lock without interrupting Console jobs.
    let deadline = Instant::now() + Duration::from_secs(2);
    let _lock = loop {
        match editor_runtime::lock(&directory, "installations.lock") {
            Err(error)
                if stop_editors
                    && error.kind() == io::ErrorKind::WouldBlock
                    && Instant::now() < deadline =>
            {
                std::thread::sleep(Duration::from_millis(50));
            }
            result => break result?,
        }
    };
    editor_runtime::release(installation, connection)?;
    if marker(&directory, "pending-release")?.as_deref() != Some(installation) {
        return require_active(&directory, installation);
    }
    fs::rename(
        directory.join("pending-release"),
        directory.join("active-release"),
    )?;
    File::open(directory)?.sync_all()
}

fn recognizes(binary: &Path, release: Uuid, connection: &str) -> io::Result<bool> {
    let info = match fs::symlink_metadata(binary) {
        Ok(info) => info,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    if !info.is_file() || info.len() <= IDENTITY_BYTES as u64 {
        return Ok(false);
    }
    let mut image = File::open(binary)?;
    let mut header = [0; 4];
    image.read_exact(&mut header)?;
    if header != *b"\x7fELF" {
        return Ok(false);
    }
    image.seek(SeekFrom::End(-(IDENTITY_BYTES as i64)))?;
    let mut tail = [0; IDENTITY_BYTES];
    image.read_exact(&mut tail)?;
    Ok(&tail[..8] == IDENTITY_TAG
        && tail[8..24] == *release.as_bytes()
        && Uuid::from_bytes(tail[24..40].try_into().unwrap())
            .simple()
            .to_string()
            == connection)
}

pub fn remove(installation: &str, connection: &str, include_current: bool) -> io::Result<usize> {
    let (_, directory, current) = editor_runtime::release(installation, connection)?;
    let _lock = editor_runtime::lock(&directory, "installations.lock")?;
    let releases = directory.join("releases");
    let active = directory.join("active-release");
    let owns_cleanup = marker(&directory, "active-release")?.as_deref() == Some(installation);
    if !owns_cleanup {
        if !include_current {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Only the active galaris-exec release can prune older versions",
            ));
        }
        // A staged or retired key is authorized to remove only its own files.
        fs::remove_dir_all(current)?;
        File::open(releases)?.sync_all()?;
        return Ok(1);
    }
    let mut obsolete = Vec::new();
    for candidate in fs::read_dir(&releases)? {
        let candidate = candidate?;
        let entry = candidate.path();
        let name = candidate.file_name();
        let Some(name) = name.to_str() else { continue };
        let Ok(release) = Uuid::parse_str(name) else {
            continue;
        };
        if release.to_string() != name || entry == current || !candidate.file_type()?.is_dir() {
            continue;
        }
        let binary = entry.join("galaris-exec");
        if recognizes(&binary, release, connection)? {
            editor_transport::installed_release(&binary, name, connection)?;
            obsolete.push(entry);
        }
    }
    if include_current {
        // Remove the authenticated executable last so a partial cleanup remains retryable.
        obsolete.push(current);
    }
    for entry in &obsolete {
        fs::remove_dir_all(entry)?;
    }
    if include_current {
        fs::remove_file(active)?;
        File::open(directory)?.sync_all()?;
    }
    File::open(releases)?.sync_all()?;
    Ok(obsolete.len())
}
