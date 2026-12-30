//! Stage, prove and activate the signed galaris-exec binary over SFTP.
use std::{
    fs::File,
    io::{Read, Write},
    path::{Path, PathBuf},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use ssh2::{FileStat, OpenFlags, OpenType, Session, Sftp};
use uuid::Uuid;
use super::{native::{self, Installation}, sftp::{self, ConsoleCredentials, ReadError}, transport};
use crate::modules::CONSOLE_PAYLOAD;

pub(crate) struct Attachment {
    file: File,
    size: u64,
    tag: [u8; 8],
}

impl Attachment {
    pub(crate) fn new(file: File, tag: [u8; 8]) -> Result<Self, ReadError> {
        let size = file.metadata().map_err(|_| ReadError::Transport)?.len();
        if size == 0 {
            return Err(ReadError::InvalidConfiguration);
        }
        Ok(Self { file, size, tag })
    }
}

/// Scoped access to a proven candidate before it is activated.
pub(crate) struct StagedRelease<'a> {
    key: &'a Installation,
    session: &'a Session,
    files: &'a Sftp,
    home: &'a Path,
    deadline: sftp::Deadline,
    path: &'a Path,
}

impl StagedRelease<'_> {
    pub(crate) fn command(&self, arguments: &[&str], input: &[u8]) -> Result<Value, ReadError> {
        self.key.command(self.session, self.files, self.home, self.deadline, self.path, arguments, input)
    }
}

pub(crate) async fn uninstall(
    ssh: ConsoleCredentials,
    keys: Vec<Installation>,
) -> Result<(), ReadError> {
    sftp::with_session(ssh, move |session, deadline| {
        let sftp = session
            .sftp()
            .map_err(|error| sftp::transport_error(&error))?;
        let home = sftp::home(session, &sftp, deadline)?;
        let uid = home_uid(&sftp, &home)?;
        for active in keys {
            let path = active.executable(&home);
            match sftp.lstat(&path) {
                Ok(_) => {
                    let result = active.command(
                        session,
                        &sftp,
                        &home,
                        deadline,
                        &path,
                        &["uninstall"],
                        b"",
                    )?;
                    if result
                        .get("removed")
                        .and_then(Value::as_u64)
                        .unwrap_or_default()
                        == 0
                    {
                        return Err(ReadError::Changed);
                    }
                }
                Err(error) if sftp::missing(&error) => (),
                Err(error) => return Err(sftp::transport_error(&error)),
            }
            let marker = active.directory(&home).join("pending-release");
            if read_marker(session, &sftp, &marker, uid, deadline)?.as_deref()
                == Some(active.id.to_string().as_str())
            {
                sftp.unlink(&marker)
                    .map_err(|error| sftp::transport_error(&error))?;
            }
        }
        Ok(())
    })
    .await
}

pub(crate) fn home_uid(sftp: &Sftp, home: &Path) -> Result<u32, ReadError> {
    let stat = sftp
        .lstat(home)
        .map_err(|error| sftp::transport_error(&error))?;
    if home == Path::new("/") || !stat.is_dir() || stat.perm.is_none_or(|mode| mode & 0o022 != 0) {
        return Err(ReadError::UnsafePath);
    }
    stat.uid.ok_or(ReadError::UnsafePath)
}

pub(crate) fn deploy(
    key: &Installation,
    session: &Session,
    deadline: sftp::Deadline,
) -> Result<String, ReadError> {
    let (exit, machine) = transport::fixed_command(session, deadline, "uname -sm")?;
    let architecture = match (exit, machine.trim()) {
        (0, "Linux x86_64") => "amd64",
        (0, "Linux aarch64") => "arm64",
        _ => return Err(ReadError::InvalidConfiguration),
    };
    let mut binary = Vec::new();
    File::open(Path::new("/opt/galaris-exec").join(architecture))
        .map_err(|_| ReadError::InvalidConfiguration)?
        .read_to_end(&mut binary)
        .map_err(|_| ReadError::Transport)?;
    if !binary.starts_with(b"\x7fELF") {
        return Err(ReadError::InvalidConfiguration);
    }
    let attachment = CONSOLE_PAYLOAD.archive(architecture)?;
    let sftp = session
        .sftp()
        .map_err(|error| sftp::transport_error(&error))?;
    let home = sftp::home(session, &sftp, deadline)?;
    let uid = home_uid(&sftp, &home)?;
    let path = key.executable(&home);
    let parent = path.parent().ok_or(ReadError::UnsafePath)?;
    let components = parent
        .strip_prefix(&home)
        .map_err(|_| ReadError::UnsafePath)?
        .components();
    let mut directory = home.clone();
    for part in components {
        directory.push(part);
        sftp::set_timeout(session, deadline)?;
        let stat = match sftp.lstat(&directory) {
            Ok(stat) => stat,
            Err(error) if sftp::missing(&error) => {
                sftp.mkdir(&directory, 0o700)
                    .map_err(|error| sftp::transport_error(&error))?;
                sftp.lstat(&directory)
                    .map_err(|error| sftp::transport_error(&error))?
            }
            Err(error) => return Err(sftp::transport_error(&error)),
        };
        let mask = if directory == home.join(".galaris") {
            0o022
        } else {
            0o077
        };
        if !stat.is_dir() || stat.uid != Some(uid) || stat.perm.is_none_or(|mode| mode & mask != 0)
        {
            return Err(ReadError::UnsafePath);
        }
        sftp::check_realpath(session, &sftp, &directory, deadline)?;
    }
    let blob = Package {
        binary,
        attachment,
        identity: key.identity(),
    };
    let digest = stage(key, session, &sftp, &home, &path, blob, deadline)?;
    CONSOLE_PAYLOAD.prepare(
        StagedRelease { key, session, files: &sftp, home: &home, deadline, path: &path },
        &digest,
    )?;
    let dir = key.directory(&home);
    let marker = dir.join("pending-release");
    let identifier = key.id.to_string();
    match read_marker(session, &sftp, &marker, uid, deadline)? {
        Some(existing) if existing != identifier => return Err(ReadError::Changed),
        Some(_) => (),
        None => publish_marker(session, &sftp, &marker, &identifier, deadline)?,
    }
    if key.command(
        session,
        &sftp,
        &home,
        deadline,
        &path,
        &["activate", "--stop-editors"],
        b"",
    )? != json!({"installation":key.id})
    {
        return Err(ReadError::Changed);
    }
    native::verify_active(key, session, &sftp, &home, deadline)?;
    path.to_str()
        .map(str::to_owned)
        .ok_or(ReadError::InvalidText)
}

struct Package {
    binary: Vec<u8>,
    attachment: Attachment,
    identity: Vec<u8>,
}

impl Package {
    fn stream(
        self,
        mut consume: impl FnMut(&[u8]) -> Result<(), ReadError>,
    ) -> Result<[u8; 32], ReadError> {
        consume(&self.binary)?;
        let mut source = self.attachment.file.take(self.attachment.size.saturating_add(1));
        let mut copied = 0;
        let mut buffer = vec![0; 128 * 1024];
        let mut hash = Sha256::new();
        loop {
            let count = source.read(&mut buffer).map_err(|_| ReadError::Transport)?;
            if count == 0 {
                break;
            }
            copied += count as u64;
            if copied > self.attachment.size {
                return Err(ReadError::Changed);
            }
            hash.update(&buffer[..count]);
            consume(&buffer[..count])?;
        }
        if copied != self.attachment.size {
            return Err(ReadError::Changed);
        }
        consume(&self.attachment.size.to_be_bytes())?;
        consume(&self.attachment.tag)?;
        consume(&self.identity)?;
        Ok(hash.finalize().into())
    }
}

fn stage(
    key: &Installation,
    session: &Session,
    sftp: &Sftp,
    home: &Path,
    path: &Path,
    blob: Package,
    deadline: sftp::Deadline,
) -> Result<[u8; 32], ReadError> {
    sftp::set_timeout(session, deadline)?;
    let size = blob.attachment
        .size
        .checked_add(blob.binary.len() as u64)
        .and_then(|bytes| bytes.checked_add(16 + blob.identity.len() as u64))
        .ok_or(ReadError::TooLarge)?;
    let receipt = json!({"installation":key.id});
    match sftp.lstat(path) {
        Ok(stat) => {
            if !stat.is_file()
                || stat.uid != Some(home_uid(sftp, home)?)
                || stat.size != Some(size)
                || stat.perm.is_none_or(|mode| mode & 0o7777 != 0o700)
            {
                return Err(ReadError::UnsafePath);
            }
            sftp::check_realpath(session, sftp, path, deadline)?;
            let mut source = sftp
                .open(path)
                .map_err(|error| sftp::transport_error(&error))?
                .take(size.saturating_add(1));
            let mut buffer = Vec::new();
            let digest = blob.stream(|expected| {
                sftp::set_timeout(session, deadline)?;
                buffer.resize(expected.len(), 0);
                source
                    .read_exact(&mut buffer)
                    .map_err(|_| ReadError::Changed)?;
                if expected != buffer {
                    return Err(ReadError::Changed);
                }
                Ok(())
            })?;
            let mut excess = [0; 1];
            if source.read(&mut excess).map_err(|_| ReadError::Transport)? != 0 {
                return Err(ReadError::Changed);
            }
            if key.command(session, sftp, home, deadline, path, &["prove"], b"")? != receipt {
                return Err(ReadError::Changed);
            }
            Ok(digest)
        }
        Err(error) if sftp::missing(&error) => {
            publish(session, sftp, path, deadline, |temporary, mut file| {
                let digest = blob.stream(|bytes| {
                    sftp::set_timeout(session, deadline)?;
                    file.write_all(bytes).map_err(|_| ReadError::Transport)
                })?;
                file.close()
                    .map_err(|error| sftp::transport_error(&error))?;
                sftp.setstat(
                    temporary,
                    FileStat {
                        size: None,
                        uid: None,
                        gid: None,
                        perm: Some(0o700),
                        atime: None,
                        mtime: None,
                    },
                )
                .map_err(|error| sftp::transport_error(&error))?;
                if key.command(session, sftp, home, deadline, temporary, &["prove"], b"")?
                    != receipt
                {
                    return Err(ReadError::Changed);
                }
                Ok(digest)
            })
        }
        Err(error) => Err(sftp::transport_error(&error)),
    }
}

fn read_marker(
    session: &Session,
    sftp: &Sftp,
    path: &Path,
    uid: u32,
    deadline: sftp::Deadline,
) -> Result<Option<String>, ReadError> {
    sftp::set_timeout(session, deadline)?;
    let stat = match sftp.lstat(path) {
        Ok(stat) => stat,
        Err(error) if sftp::missing(&error) => return Ok(None),
        Err(error) => return Err(sftp::transport_error(&error)),
    };
    if !stat.is_file()
        || stat.uid != Some(uid)
        || stat.perm.is_none_or(|mode| mode & 0o077 != 0)
        || stat.size != Some(37)
    {
        return Err(ReadError::UnsafePath);
    }
    sftp::check_realpath(session, sftp, path, deadline)?;
    let mut value = String::new();
    sftp.open(path)
        .map_err(|error| sftp::transport_error(&error))?
        .take(38)
        .read_to_string(&mut value)
        .map_err(|_| ReadError::InvalidText)?;
    let id = value.strip_suffix('\n').ok_or(ReadError::InvalidText)?;
    if Uuid::parse_str(id)
        .ok()
        .is_none_or(|uuid| uuid.to_string() != id)
    {
        return Err(ReadError::InvalidText);
    }
    Ok(Some(id.to_owned()))
}

fn publish_marker(
    session: &Session,
    sftp: &Sftp,
    marker: &Path,
    id: &str,
    deadline: sftp::Deadline,
) -> Result<(), ReadError> {
    publish(session, sftp, marker, deadline, |_, mut file| {
        writeln!(file, "{id}").map_err(|_| ReadError::Transport)?;
        file.close().map_err(|error| sftp::transport_error(&error))
    })
}

/// SFTP v3 rename with no flags must fail if the destination already exists.
fn publish<T>(
    session: &Session,
    sftp: &Sftp,
    destination: &Path,
    deadline: sftp::Deadline,
    write: impl FnOnce(&Path, ssh2::File) -> Result<T, ReadError>,
) -> Result<T, ReadError> {
    let temporary: PathBuf = destination.with_file_name(format!(".staged-{}", Uuid::new_v4()));
    sftp::set_timeout(session, deadline)?;
    let file = sftp
        .open_mode(
            &temporary,
            OpenFlags::WRITE | OpenFlags::EXCLUSIVE | OpenFlags::CREATE,
            0o600,
            OpenType::File,
        )
        .map_err(|error| sftp::transport_error(&error))?;
    let result = write(&temporary, file).and_then(|value| {
        sftp::set_timeout(session, deadline)?;
        sftp.rename(&temporary, destination, Some(ssh2::RenameFlags::empty()))
            .map_err(|error| sftp::transport_error(&error))?;
        Ok(value)
    });
    if result.is_err() {
        if let Err(error) = sftp.unlink(&temporary)
            && !sftp::missing(&error)
        {
            tracing::warn!("Could not remove a partial Console release upload");
        }
    }
    result
}

#[cfg(test)]
#[path = "../tests/deployment/mod.rs"]
mod tests;
