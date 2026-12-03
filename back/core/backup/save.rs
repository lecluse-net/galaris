//! Owner of v1 archive creation and no-clobber publication.

use std::collections::{BTreeMap, HashMap};
use std::ffi::CStr;
use std::fs::{self, File, Metadata, OpenOptions, Permissions};
use std::io::{self, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt, chown};
use std::path::{Path, PathBuf};

use flate2::{Compression, write::GzEncoder};
use serde::Serialize;
use sha2::{Digest, Sha256};
use tar::{Builder, EntryType, Header};

use crate::{
    Error,
    archive::{MANIFEST, PAYLOADS, digest_input, open_regular, private_file},
    postgres::Installation,
};

#[derive(Serialize)]
struct Manifest {
    format: &'static str,
    version: u8,
    excluded: [&'static str; 1],
    image: String,
    postgres_version: String,
    encryption_key_sha256: String,
    sha256: BTreeMap<&'static str, String>,
}

#[derive(Serialize)]
struct Secrets<'a> {
    #[serde(rename = "ENCRYPTION_MASTER_KEY", skip_serializing_if = "Option::is_none")]
    key: Option<&'a str>,
    #[serde(rename = "AUTH_SECRET_KEY", skip_serializing_if = "Option::is_none")]
    auth: Option<&'a str>,
}

fn data_io(error: io::Error) -> Error { Error::io("write backup data tar", error) }

fn publish_io(error: io::Error) -> Error { Error::io("publish backup archive", error) }

fn output_target(archive: &Path, data: &Path) -> Result<(PathBuf, PathBuf), Error> {
    let data: PathBuf = data.components().collect();
    if !fs::symlink_metadata(&data).map_err(|error| Error::io("inspect backup data root", error))?.is_dir() {
        return Err(Error::new("Data root must be a real directory"));
    }
    let data = data.canonicalize().map_err(|error| Error::io("resolve backup data root", error))?;
    let archive = std::path::absolute(archive).map_err(publish_io)?;
    let name = archive.file_name().ok_or_else(|| Error::new("Backup archive requires a filename"))?;
    let parent = archive.parent().ok_or_else(|| Error::new("Backup archive requires a parent directory"))?;
    // Resolve the nearest existing ancestor before mkdir, including any
    // symlinks. Never create missing archive directories inside the data tree.
    let mut existing = parent;
    let mut missing = Vec::new();
    let mut resolved = loop {
        match existing.canonicalize() {
            Ok(path) => break path,
            Err(error) if error.kind() == io::ErrorKind::NotFound
                && matches!(fs::symlink_metadata(existing), Err(error) if error.kind() == io::ErrorKind::NotFound) =>
            {
                missing.push(existing.file_name().ok_or_else(|| Error::new("Invalid backup archive parent"))?);
                existing = existing.parent().ok_or_else(|| Error::new("Invalid backup archive parent"))?;
            }
            Err(error) => return Err(Error::io("resolve backup archive parent", error)),
        }
    };
    for component in missing.into_iter().rev() {
        resolved.push(component);
    }
    if resolved.starts_with(&data) {
        return Err(Error::new("Backup archives must be stored outside /data"));
    }
    let target = resolved.join(name);
    match target.symlink_metadata() {
        Ok(_) => return Err(Error::new("Backup destination already exists")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => (),
        Err(error) => return Err(publish_io(error)),
    }
    Ok((target, data))
}

fn setting(name: &'static str, default: &str) -> Result<String, Error> {
    match std::env::var(name) {
        Ok(value) => Ok(value),
        Err(std::env::VarError::NotPresent) => Ok(default.to_owned()),
        Err(_) => Err(Error::new(format!("Invalid UTF-8 setting {name}"))),
    }
}

fn publish_owner() -> Result<(u32, u32), Error> {
    // No arguments and no memory access through these accessors.
    let (uid, gid) = unsafe { (libc::getuid(), libc::getgid()) };
    let id = |name, default: u32| setting(name, &default.to_string())?.parse::<u32>()
        .map_err(|_| Error::new(format!("Invalid backup publication setting {name}")));
    Ok((id("GALARIS_BACKUP_UID", uid)?, id("GALARIS_BACKUP_GID", gid)?))
}

fn account_name(id: u32, group: bool) -> Vec<u8> {
    let mut storage = vec![0_u8; 1024];
    loop {
        // The reentrant NSS functions populate the supplied struct and
        // return strings borrowed from storage. Copy before releasing it.
        let (status, name) = unsafe {
            let buffer = storage.as_mut_ptr().cast();
            if group {
                let mut value = std::mem::MaybeUninit::<libc::group>::uninit();
                let mut found = std::ptr::null_mut();
                let status = libc::getgrgid_r(id, value.as_mut_ptr(), buffer, storage.len(), &mut found);
                (status, if status == 0 && !found.is_null() { (*found).gr_name } else { std::ptr::null_mut() })
            } else {
                let mut value = std::mem::MaybeUninit::<libc::passwd>::uninit();
                let mut found = std::ptr::null_mut();
                let status = libc::getpwuid_r(id, value.as_mut_ptr(), buffer, storage.len(), &mut found);
                (status, if status == 0 && !found.is_null() { (*found).pw_name } else { std::ptr::null_mut() })
            }
        };
        if status == libc::ERANGE && storage.len() < 128 * 1024 {
            storage.resize(storage.len() * 2, 0);
            continue;
        }
        return if status == 0 && !name.is_null() {
            // SAFETY: NSS supplies a terminated name within live storage.
            unsafe { CStr::from_ptr(name).to_bytes().to_vec() }
        } else {
            Vec::new()
        };
    }
}

#[derive(Default)]
struct DataTree {
    hardlinks: HashMap<(u64, u64), PathBuf>,
    users: HashMap<u32, Vec<u8>>,
    groups: HashMap<u32, Vec<u8>>,
}

impl DataTree {
    fn write(
        &mut self, tar: &mut Builder<File>, root: &Path, relative: &Path,
    ) -> Result<(), Error> {
        let path = root.join(relative);
        let metadata = path.symlink_metadata().map_err(data_io)?;
        let ty = metadata.file_type();
        if ty.is_socket() {
            return Ok(()); // Historical tarfile skips sockets.
        }
        if ty.is_symlink() {
            let target = path.read_link().map_err(data_io)?;
            self.append(tar, relative, &metadata, EntryType::Symlink, Some(&target), io::empty())?;
        } else if ty.is_dir() {
            self.append(tar, relative, &metadata, EntryType::Directory, None, io::empty())?;
            for name in children(&path)? {
                self.write(tar, root, &relative.join(name))?;
            }
        } else if ty.is_file() {
            let mut input = open_regular(&path).map_err(data_io)?;
            let opened = input.metadata().map_err(data_io)?;
            if !unchanged(&metadata, &opened) {
                return Err(Error::new("Backup data file changed while opening"));
            }
            let inode = (opened.dev(), opened.ino());
            if let Some(target) = self.hardlinks.get(&inode).cloned() {
                self.append(tar, relative, &opened, EntryType::Link, Some(&target), io::empty())?;
            } else {
                let mut bytes = (&mut input).take(opened.len());
                self.append(tar, relative, &opened, EntryType::Regular, None, &mut bytes)?;
                if bytes.limit() != 0 || !unchanged(&opened, &input.metadata().map_err(data_io)?) {
                    return Err(Error::new("Backup data file changed during capture"));
                }
                if opened.nlink() > 1 {
                    self.hardlinks.insert(inode, relative.to_owned());
                }
            }
        } else {
            // The historical verifier cannot stage devices or FIFOs.
            return Err(Error::new("Unsupported data archive member"));
        }
        Ok(())
    }

    fn append(
        &mut self, tar: &mut Builder<File>, name: &Path, metadata: &Metadata,
        kind: EntryType, link: Option<&Path>, bytes: impl Read,
    ) -> Result<(), Error> {
        let mut header = Header::new_ustar();
        header.set_entry_type(kind);
        header.set_mode(metadata.mode() & 0o7777);
        let size = if kind.is_file() { metadata.len() } else { 0 };
        header.set_size(size);
        header.set_uid(u64::from(metadata.uid()));
        header.set_gid(u64::from(metadata.gid()));
        header.set_mtime(metadata.mtime().max(0) as u64);

        let user = self.users.entry(metadata.uid()).or_insert_with(|| account_name(metadata.uid(), false));
        let group = self.groups.entry(metadata.gid()).or_insert_with(|| account_name(metadata.gid(), true));
        let raw_path = name.as_os_str().as_bytes();
        let raw_link = link.map(|path| path.as_os_str().as_bytes());
        let exact_time = decimal_timestamp(metadata);
        let size_text = size.to_string();
        let mut fields = Vec::with_capacity(8);
        if [raw_path, user.as_slice(), group.as_slice()].into_iter().chain(raw_link)
            .any(|value| std::str::from_utf8(value).is_err())
        {
            fields.push(("hdrcharset", b"BINARY".as_slice()));
        }
        fields.extend([("path", raw_path), ("mtime", exact_time.as_bytes())]);
        if !user.is_empty() { fields.push(("uname", user.as_slice())); }
        if !group.is_empty() { fields.push(("gname", group.as_slice())); }
        if let Some(link) = raw_link { fields.push(("linkpath", link)); }
        if size > 0o77_777_777_777 { fields.push(("size", size_text.as_bytes())); }
        tar.append_pax_extensions(fields).map_err(data_io)?;
        // The ordinary header is a transport fallback. The full POSIX
        // name/target, including literal LF, is in the authoritative PAX fields.
        tar.append_data(&mut header, "member", bytes).map_err(data_io)
    }
}

fn decimal_timestamp(metadata: &Metadata) -> String {
    let total = i128::from(metadata.mtime()) * 1_000_000_000 + i128::from(metadata.mtime_nsec());
    let absolute = total.abs();
    format!("{}{}.{:09}", if total < 0 { "-" } else { "" },
            absolute / 1_000_000_000, absolute % 1_000_000_000)
}

fn unchanged(a: &Metadata, b: &Metadata) -> bool {
    (a.dev(), a.ino(), a.len(), a.mtime(), a.mtime_nsec(), a.ctime(), a.ctime_nsec())
        == (b.dev(), b.ino(), b.len(), b.mtime(), b.mtime_nsec(), b.ctime(), b.ctime_nsec())
}

fn children(path: &Path) -> Result<Vec<std::ffi::OsString>, Error> {
    let mut names = fs::read_dir(path).map_err(data_io)?
        .map(|entry| entry.map(|entry| entry.file_name()))
        .collect::<Result<Vec<_>, _>>().map_err(data_io)?;
    names.sort_unstable();
    Ok(names)
}

fn capture_data(path: &Path, data: &Path) -> Result<(), Error> {
    let mut tar = Builder::new(private_file(path).map_err(data_io)?);
    let mut tree = DataTree::default();
    for name in children(data)? {
        if name != "files" {
            tree.write(&mut tar, data, Path::new(&name))?;
        }
    }
    tar.finish().map_err(data_io)
}

fn write_json(path: &Path, value: &impl Serialize) -> Result<(), Error> {
    let mut file = private_file(path).map_err(publish_io)?;
    serde_json::to_writer_pretty(&mut file, value).map_err(|_| Error::new("Write backup metadata failed"))?;
    file.write_all(b"\n").map_err(publish_io)
}

fn build_snapshot(
    workspace: &Path, data: &Path, configuration: &Path,
    installation: &Installation, secrets: Secrets<'_>, diagnostics: &mut dyn Write,
) -> Result<File, Error> {
    let dump = workspace.join("database.dump");
    private_file(&dump).map_err(|error| Error::io("prepare private PostgreSQL dump", error))?;
    installation.write_dump(&dump, diagnostics)?;
    capture_data(&workspace.join("data.tar"), data)?;
    let input = OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK)
        .open(configuration).map_err(|error| Error::io("open backup configuration", error))?;
    if !input.metadata().map_err(publish_io)?.is_file() {
        return Err(Error::new("Backup configuration must be a regular file"));
    }
    digest_input(input, private_file(&workspace.join("configuration.env")).map_err(publish_io)?)
        .map_err(|error| Error::io("copy backup configuration", error))?;
    write_json(&workspace.join("secrets.json"), &secrets)?;
    let sha256 = PAYLOADS.into_iter().map(|name| {
        let file = File::open(workspace.join(name)).map_err(publish_io)?;
        let (_, sha) = digest_input(file, io::sink()).map_err(publish_io)?;
        Ok((name, sha))
    }).collect::<Result<BTreeMap<_, _>, Error>>()?;
    let manifest = Manifest {
        format: "galaris-backup", version: 1, excluded: ["/data/files"],
        image: setting("GALARIS_BACKUP_IMAGE", "unknown")?,
        postgres_version: installation.server_version(&[], diagnostics)?.to_string(),
        encryption_key_sha256: format!("{:x}", Sha256::digest(secrets.key.unwrap_or_default())),
        sha256,
    };
    write_json(&workspace.join(MANIFEST), &manifest)?;
    let candidate = private_file(&workspace.join("archive.tar.gz")).map_err(publish_io)?;
    let mut archive = Builder::new(GzEncoder::new(candidate, Compression::default()));
    for name in PAYLOADS.into_iter().chain([MANIFEST]) {
        let mut payload = File::open(workspace.join(name)).map_err(publish_io)?;
        archive.append_file(name, &mut payload).map_err(publish_io)?;
    }
    archive.into_inner().and_then(GzEncoder::finish).map_err(publish_io)
}

/// Publish a v1 backup without mutating application data or database rows.
/// The maintenance launcher is responsible for serializing and quiescing
/// writers before calling this operation.
pub fn save(
    archive: &Path, data: &Path, configuration: &Path, diagnostics: &mut dyn Write,
) -> Result<(), Error> {
    let (target, data) = output_target(archive, data)?;
    let installation = Installation::read(Path::new("/installed-environment.json"))?;
    let (key, auth) = installation.installed_secrets();
    publish(&target, &data, configuration, &installation, Secrets { key: Some(key), auth: Some(auth) }, diagnostics)
}

pub(crate) fn save_recovery(
    archive: &Path, data: &Path, configuration: &Path, installation: &Installation, diagnostics: &mut dyn Write,
) -> Result<(), Error> {
    let (target, data) = output_target(archive, data)?;
    let (key, auth) = installation.recovery_secrets();
    publish(&target, &data, configuration, installation, Secrets { key, auth }, diagnostics)
}

fn publish(
    target: &Path, data: &Path, configuration: &Path,
    installation: &Installation, secrets: Secrets<'_>, diagnostics: &mut dyn Write,
) -> Result<(), Error> {
    let (uid, gid) = publish_owner()?;
    let parent = target.parent().ok_or_else(|| Error::new("Missing backup parent directory"))?;
    fs::create_dir_all(parent).map_err(publish_io)?;
    if parent.canonicalize().map_err(publish_io)? != parent {
        return Err(Error::new("Backup archive parent changed before publication"));
    }
    let workspace = tempfile::Builder::new().prefix(".galaris-save-")
        .permissions(Permissions::from_mode(0o700)).tempdir_in(parent).map_err(publish_io)?;
    let result = (|| {
        let candidate = workspace.path().join("archive.tar.gz");
        let file = build_snapshot(workspace.path(), data, configuration, installation, secrets, diagnostics)?;
        chown(&candidate, Some(uid), Some(gid)).map_err(publish_io)?;
        file.set_permissions(Permissions::from_mode(0o600)).map_err(publish_io)?;
        file.sync_all().map_err(publish_io)?;
        fs::hard_link(candidate, target).map_err(|error| {
            if error.kind() == io::ErrorKind::AlreadyExists {
                Error::new("Backup destination already exists")
            } else {
                publish_io(error)
            }
        })?;
        File::open(parent).and_then(|directory| directory.sync_all())
            .map_err(|error| Error::io("backup published but directory could not be synced", error))
    })();
    let cleanup = workspace.close().map_err(|error| Error::io("remove backup save workspace", error));
    match (result, cleanup) {
        (Err(primary), Err(cleanup)) => {
            if writeln!(diagnostics, "Backup save cleanup failed: {cleanup}").is_err() {
                return Err(Error::new(format!("{primary}; save cleanup failed and its diagnostic could not be written: {cleanup}")));
            }
            Err(primary)
        }
        (Err(primary), Ok(())) => Err(primary),
        (Ok(()), cleanup) => cleanup,
    }
}

#[cfg(test)]
#[path = "save_tests.rs"]
mod tests;
