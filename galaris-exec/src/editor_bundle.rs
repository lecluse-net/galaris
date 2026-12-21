//! Verify and expand VS Code from the tail of the signed installation artifact.

use crate::IDENTITY_BYTES;
use flate2::read::GzDecoder;
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path};
use tar::Archive;

const TRAILER_BYTES: usize = 16;
const ARCHIVE_TAG: &[u8; 8] = b"GALXVS01";
const MAX_COMPRESSED: u64 = 512 * 1024 * 1024;
const MAX_UNCOMPRESSED: u64 = 1536 * 1024 * 1024;
const MAX_ENTRIES: usize = 50_000;

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn archive(executable: &mut File) -> io::Result<(u64, u64)> {
    let tail = executable.seek(SeekFrom::End(-((IDENTITY_BYTES + TRAILER_BYTES) as i64)))?;
    let mut trailer = [0; TRAILER_BYTES];
    executable.read_exact(&mut trailer)?;
    if &trailer[8..] != ARCHIVE_TAG {
        return Err(invalid(
            "The galaris-exec executable is missing the bundled VS Code archive",
        ));
    }
    let length = u64::from_be_bytes(trailer[..8].try_into().unwrap());
    if length == 0 || length > MAX_COMPRESSED || length >= tail {
        return Err(invalid("Invalid compressed VS Code archive size"));
    }
    Ok((tail - length, length))
}

fn unpack(compressed: impl Read, directory: &Path) -> io::Result<()> {
    let mut archive = Archive::new(GzDecoder::new(compressed).take(MAX_UNCOMPRESSED + 1));
    archive.set_overwrite(false);
    archive.set_preserve_permissions(false);
    archive.set_preserve_mtime(false);
    let mut total = 0;
    for (number, entry) in archive.entries()?.enumerate() {
        let mut entry = entry?;
        total = u64::checked_add(total, entry.size())
            .ok_or_else(|| invalid("The VS Code archive exceeds its size limit"))?;
        if number >= MAX_ENTRIES || total > MAX_UNCOMPRESSED {
            return Err(invalid("The VS Code archive exceeds its unpacking limits"));
        }
        let kind = entry.header().entry_type();
        if !(kind.is_dir() || kind.is_file())
            || !entry
                .path()?
                .components()
                .all(|component| matches!(component, Component::Normal(_) | Component::CurDir))
        {
            return Err(invalid(
                "The VS Code archive contains an unsupported file or path",
            ));
        }
        if !entry.unpack_in(directory)? {
            return Err(invalid(
                "A VS Code archive path leaves its installation directory",
            ));
        }
    }
    let mut rest = archive.into_inner();
    io::copy(&mut rest, &mut io::sink())?;
    if rest.limit() == 0 {
        return Err(invalid(
            "The expanded VS Code archive exceeds its size limit",
        ));
    }
    let entry = fs::symlink_metadata(directory.join("bin/code-server"))?;
    if !entry.is_file() || entry.mode() & 0o100 == 0 {
        return Err(invalid(
            "The bundled VS Code launcher is missing or is not executable",
        ));
    }
    Ok(())
}

pub fn prepare(release: &Path, expected_hash: &[u8]) -> io::Result<()> {
    if expected_hash.len() != 32 {
        return Err(invalid("The signed VS Code archive digest must be SHA-256"));
    }
    let _lock = super::editor_runtime::lock(release, "editor-prepare.lock")?;
    let installed = release.join("vscode");
    match fs::symlink_metadata(&installed) {
        Ok(_) => {
            super::editor_runtime::validate_private_dir(&installed)?;
            if fs::read(installed.join(".galaris-archive-sha256"))? == expected_hash {
                return Ok(());
            }
            return Err(invalid(
                "The installed VS Code distribution has a different archive digest",
            ));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => (),
        Err(error) => return Err(error),
    }
    let mut executable = File::open("/proc/self/exe")?;
    let (offset, length) = archive(&mut executable)?;
    executable.seek(SeekFrom::Start(offset))?;
    let mut hasher = Sha256::new();
    let mut remaining = length;
    let mut buffer = [0; 16 * 1024];
    while remaining != 0 {
        let count = remaining.min(buffer.len() as u64) as usize;
        executable.read_exact(&mut buffer[..count])?;
        hasher.update(&buffer[..count]);
        remaining -= count as u64;
    }
    if &hasher.finalize()[..] != expected_hash {
        return Err(invalid(
            "The bundled VS Code archive does not match the Galaris signature",
        ));
    }
    executable.seek(SeekFrom::Start(offset))?;
    let staging = release.join(".vscode-extracting");
    // This directory belongs to a verified release and is covered by its preparation lock.
    match fs::remove_dir_all(&staging) {
        Ok(()) => (),
        Err(error) if error.kind() == io::ErrorKind::NotFound => (),
        Err(error) => return Err(error),
    }
    super::editor_runtime::private_dir(&staging)?;
    let result = (|| {
        unpack(executable.take(length), &staging)?;
        fs::set_permissions(&staging, fs::Permissions::from_mode(0o700))?;
        let marker = staging.join(".galaris-archive-sha256");
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(marker)?;
        file.write_all(expected_hash)?;
        file.sync_all()?;
        fs::rename(&staging, installed)?;
        File::open(release)?.sync_all()
    })();
    if result.is_err()
        && let Err(error) = fs::remove_dir_all(&staging)
        && error.kind() != io::ErrorKind::NotFound
    {
        eprintln!("Cleaning up incomplete bundled VS Code files: {error}");
    }
    result
}
