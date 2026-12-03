use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};

use flate2::read::MultiGzDecoder;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use tar::{Archive, Entry, EntryType};
use tempfile::TempDir;
use zeroize::Zeroizing;

use crate::Error;

pub(crate) const PAYLOADS: [&str; 4] = ["database.dump", "data.tar", "configuration.env", "secrets.json"];
pub(crate) const MANIFEST: &str = "manifest.json";
const CONTROL_MAX: usize = 1024 * 1024;

#[derive(Deserialize)]
#[serde(untagged)]
enum Version {
    Text(String),
    Number(u32),
}

impl Version {
    fn major(&self) -> Option<u32> {
        let value = match self {
            Self::Text(value) => value.trim().parse::<u32>().ok()?,
            Self::Number(value) => *value,
        };
        (value >= 10_000).then_some(value / 10_000)
    }
}

#[derive(Deserialize)]
struct Manifest {
    format: String,
    version: u32,
    excluded: Vec<String>,
    postgres_version: Version,
    encryption_key_sha256: String,
    sha256: BTreeMap<String, String>,
}

#[derive(Deserialize)]
struct Secrets {
    #[serde(default, rename = "ENCRYPTION_MASTER_KEY")]
    master: String,
    #[serde(default, rename = "AUTH_SECRET_KEY")]
    auth: String,
}

/// A v1 snapshot which has passed its membership, checksum and secret checks.
/// Never reopen the original path to verify the database or stage the data.
pub(crate) struct VerifiedBackup<'workspace> {
    workspace: &'workspace Path,
    postgres_major: u32,
    master: Zeroizing<String>,
    auth: Zeroizing<String>,
}

pub(crate) fn workspace_for(path: &Path) -> Result<TempDir, Error> {
    // Same filesystem as the archive, as in the historical launcher. The
    // generated directory and all plaintext files have owner-only modes.
    let parent = path.parent().filter(|path| !path.as_os_str().is_empty()).unwrap_or(Path::new("."));
    tempfile::Builder::new().prefix(".galaris-verify-").permissions(fs::Permissions::from_mode(0o700)).tempdir_in(parent)
        .map_err(|error| Error::io("create private backup workspace", error))
}

pub(crate) fn control_file(file: File) -> Result<Zeroizing<Vec<u8>>, Error> {
    let mut buffer = Zeroizing::new(Vec::new());
    file.take(CONTROL_MAX as u64 + 1).read_to_end(&mut buffer)
        .map_err(|error| Error::io("read backup control file", error))?;
    if buffer.len() > CONTROL_MAX {
        return Err(Error::new("Backup control file exceeds the format limit"));
    }
    Ok(buffer)
}

pub(crate) fn open_regular(path: &Path) -> io::Result<File> {
    // Reject the last symlink on open, not via a preceding lstat check.
    // O_NONBLOCK prevents waiting on a substituted FIFO before fstat.
    let file = OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a regular file"));
    }
    Ok(file)
}

pub(crate) fn private_file(path: &Path) -> io::Result<File> {
    OpenOptions::new().write(true).create_new(true).mode(0o600).open(path)
}

pub(crate) fn digest_input(mut source: impl Read, mut destination: impl Write) -> io::Result<(u64, String)> {
    let mut digest = Sha256::new();
    let mut bytes = 0;
    let mut chunk = Zeroizing::new([0_u8; 64 * 1024]);
    loop {
        let count = source.read(&mut chunk[..])?;
        if count == 0 {
            return Ok((bytes, format!("{:x}", digest.finalize())));
        }
        bytes += count as u64;
        digest.update(&chunk[..count]);
        destination.write_all(&chunk[..count])?;
    }
}

fn data_io(error: io::Error) -> Error {
    Error::io("read or stage data archive", error)
}

fn outer_io(error: io::Error) -> Error {
    Error::io("read or stage backup archive", error)
}

fn verify_padding(mut stream: impl Read) -> io::Result<()> {
    // Complete the gzip reader to verify the member trailer too. A tar
    // terminator must not conceal further entries or trailing garbage.
    let mut buffer = [0; 8192];
    loop {
        let read = stream.read(&mut buffer)?;
        if read == 0 {
            return Ok(());
        }
        if buffer[..read].iter().any(|byte| *byte != 0) {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "nonzero tar padding"));
        }
    }
}

fn check_pax<R: Read>(member: &mut Entry<'_, R>) -> io::Result<()> {
    if let Some(fields) = member.pax_extensions()? {
        for field in fields {
            // Refuse malformed records instead of accidentally falling back
            // to a truncated original path if the parser skips an override.
            field?;
        }
    }
    Ok(())
}

fn unpack(path: &Path, workspace: &Path) -> Result<Manifest, Error> {
    let input = open_regular(path).map_err(|error| Error::io("open regular backup archive", error))?;
    let mut tar = Archive::new(MultiGzDecoder::new(input));
    let mut actual = BTreeMap::new();
    let mut seen = BTreeSet::new();
    for member in tar.entries().map_err(outer_io)? {
        let mut member = member.map_err(outer_io)?;
        check_pax(&mut member).map_err(outer_io)?;
        let raw = member.path_bytes();
        let name = PAYLOADS.iter().copied().chain([MANIFEST]).find(|name| name.as_bytes() == raw.as_ref())
            .filter(|_| regular(member.header().entry_type()))
            .ok_or_else(|| Error::new("Invalid backup archive members"))?;
        if !seen.insert(name) {
            return Err(Error::new("Invalid backup archive members"));
        }
        if matches!(name, MANIFEST | "secrets.json") && member.size() > CONTROL_MAX as u64 {
            return Err(Error::new("Backup control file exceeds the format limit"));
        }
        let size = member.size();
        let output = private_file(&workspace.join(name)).map_err(outer_io)?;
        let (bytes, hash) = digest_input(&mut member, output).map_err(outer_io)?;
        if bytes != size {
            return Err(Error::new("Truncated backup archive member"));
        }
        if name != MANIFEST {
            actual.insert(name, hash);
        }
    }
    verify_padding(tar.into_inner()).map_err(outer_io)?;
    if seen.len() != 5 {
        return Err(Error::new("Invalid backup archive members"));
    }
    let bytes = control_file(File::open(workspace.join(MANIFEST)).map_err(outer_io)?)?;
    let manifest: Manifest = serde_json::from_slice(&bytes).map_err(|_| Error::new("Invalid backup manifest"))?;
    if manifest.format != "galaris-backup" || manifest.version != 1 || manifest.excluded != ["/data/files"] {
        return Err(Error::new("Unsupported backup manifest"));
    }
    if manifest.sha256.len() != PAYLOADS.len() || !PAYLOADS.iter().all(|name| manifest.sha256.contains_key(*name)) {
        return Err(Error::new("Incomplete backup checksums"));
    }
    for name in PAYLOADS {
        if actual[name] != manifest.sha256[name] {
            return Err(Error::new(format!("Checksum mismatch: {name}")));
        }
    }
    Ok(manifest)
}

impl<'workspace> VerifiedBackup<'workspace> {
    pub(crate) fn open(path: &Path, workspace: &'workspace Path, current_key: &str) -> Result<Self, Error> {
        let manifest = unpack(path, workspace)?;
        let current_hash = format!("{:x}", Sha256::digest(current_key));
        if current_hash != manifest.encryption_key_sha256 {
            return Err(Error::new("Encryption key differs: recover ENCRYPTION_MASTER_KEY from secrets.json before restoration"));
        }
        let bytes = control_file(File::open(workspace.join("secrets.json")).map_err(outer_io)?)?;
        let secrets: Secrets = serde_json::from_slice(&bytes).map_err(|_| Error::new("Invalid backup recovery secrets"))?;
        let master = Zeroizing::new(secrets.master);
        let auth = Zeroizing::new(secrets.auth);
        if format!("{:x}", Sha256::digest(master.as_bytes())) != manifest.encryption_key_sha256 {
            return Err(Error::new("Backup recovery key does not match the manifest"));
        }
        let postgres_major = manifest.postgres_version.major().ok_or_else(|| Error::new("Invalid backup PostgreSQL version"))?;
        Ok(Self { workspace, postgres_major, master, auth })
    }

    pub(crate) fn postgres_major(&self) -> u32 { self.postgres_major }

    pub(crate) fn dump_path(&self) -> PathBuf { self.workspace.join("database.dump") }

    pub(crate) fn secrets_for_redaction(&self) -> [&str; 2] { [self.master.as_str(), self.auth.as_str()] }

    pub(crate) fn dump(&self) -> PathBuf { self.workspace.join("database.dump") }

    pub(crate) fn secrets(&self) -> [&str; 2] { [self.master.as_str(), self.auth.as_str()] }

    #[cfg(test)]
    pub(crate) fn stage_data(&self) -> Result<(), Error> {
        self.stage_at(&self.workspace.join("data"))
    }

    pub(crate) fn data_tar(&self) -> PathBuf { self.workspace.join("data.tar") }

    pub(crate) fn stage_at(&self, destination: &Path) -> Result<(), Error> {
        let path = self.data_tar();
        let plan = plan_data(&path)?;
        stage_data(&path, destination, &plan)
    }
}

#[derive(PartialEq, Eq)]
enum Kind {
    File,
    Directory,
    Symlink(PathBuf),
    Hardlink(PathBuf),
}

fn regular(kind: EntryType) -> bool {
    kind.is_file() || kind.is_contiguous() || kind.is_gnu_sparse()
}

pub(crate) fn data_path(bytes: &[u8]) -> Result<PathBuf, Error> {
    let invalid = || Error::new("Unsafe data archive member");
    if bytes.starts_with(b"/") || bytes.contains(&0) {
        return Err(invalid());
    }
    let mut path = PathBuf::new();
    for component in bytes.split(|byte| *byte == b'/').filter(|part| !part.is_empty() && *part != b".") {
        if component == b".." || (path.as_os_str().is_empty() && component == b"files") {
            return Err(invalid());
        }
        path.push(OsStr::from_bytes(component));
    }
    if path.as_os_str().is_empty() { Err(invalid()) } else { Ok(path) }
}

fn link_target<R: Read>(member: &Entry<'_, R>) -> Result<PathBuf, Error> {
    let bytes = member.link_name_bytes().filter(|path| !path.is_empty() && !path.contains(&0))
        .ok_or_else(|| Error::new("Unsafe data archive link target"))?;
    Ok(PathBuf::from(OsStr::from_bytes(&bytes)))
}

fn plan_data(path: &Path) -> Result<BTreeMap<PathBuf, Kind>, Error> {
    let mut archive = Archive::new(File::open(path).map_err(data_io)?);
    let mut entries = BTreeMap::new();
    for member in archive.entries().map_err(data_io)? {
        let mut member = member.map_err(data_io)?;
        check_pax(&mut member).map_err(data_io)?;
        let path = data_path(&member.path_bytes())?;
        let kind = match member.header().entry_type() {
            kind if regular(kind) => Kind::File,
            EntryType::Directory => Kind::Directory,
            EntryType::Symlink => Kind::Symlink(link_target(&member)?),
            EntryType::Link => Kind::Hardlink(link_target(&member)?),
            _ => return Err(Error::new("Unsafe data archive member")),
        };
        if let Kind::Hardlink(target) = &kind
            && entries.get(target) != Some(&Kind::File)
        {
            return Err(Error::new("Unsafe data archive hardlink"));
        }
        if entries.insert(path, kind).is_some() {
            return Err(Error::new("Unsafe duplicate data archive member"));
        }
    }
    verify_padding(archive.into_inner()).map_err(data_io)?;
    for (name, kind) in &entries {
        if name.ancestors().skip(1).any(|ancestor| entries.get(ancestor).is_some_and(|kind| *kind != Kind::Directory)) {
            return Err(Error::new("Data archive traverses a non-directory"));
        }
        if let Kind::Hardlink(target) = kind {
            // Python checks the link target in the set of archive members,
            // not against the host or a symlink it might refer to.
            let normalized = data_path(target.as_os_str().as_bytes())?;
            if target.as_os_str() != normalized.as_os_str() || entries.get(target) != Some(&Kind::File) {
                return Err(Error::new("Unsafe data archive hardlink"));
            }
        }
    }
    Ok(entries)
}

fn stage_data(path: &Path, destination: &Path, entries: &BTreeMap<PathBuf, Kind>) -> Result<(), Error> {
    fs::DirBuilder::new().mode(0o700).create(destination).map_err(data_io)?;
    for (name, kind) in entries {
        let path = destination.join(name);
        let directory = if *kind == Kind::Directory { path.as_path() } else {
            path.parent().ok_or_else(|| Error::new("Invalid backup staging path"))?
        };
        fs::DirBuilder::new().mode(0o700).recursive(true).create(directory).map_err(data_io)?;
    }
    let mut archive = Archive::new(File::open(path).map_err(data_io)?);
    for member in archive.entries().map_err(data_io)? {
        let mut member = member.map_err(data_io)?;
        let name = data_path(&member.path_bytes())?;
        if entries.get(&name) == Some(&Kind::File) {
            let mut output = private_file(&destination.join(name)).map_err(data_io)?;
            if io::copy(&mut member, &mut output).map_err(data_io)? != member.size() {
                return Err(Error::new("Truncated data archive member"));
            }
        }
    }
    // Create links only after all ordinary files and directories exist, and
    // never follow a symbolic-link leaf.
    for (name, kind) in entries {
        match kind {
            Kind::Symlink(target) => symlink(target, destination.join(name)).map_err(data_io)?,
            Kind::Hardlink(target) => fs::hard_link(destination.join(target), destination.join(name)).map_err(data_io)?,
            Kind::Directory | Kind::File => (),
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "archive_tests.rs"]
mod tests;
