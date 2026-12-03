//! Private filesystem staging and reversible moves for the restore owner.

use std::ffi::{CString, OsString};
use std::fs::{self, File, Permissions};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt, chown, lchown};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use tar::{Archive, Entry, EntryType};

use crate::{Error, archive::{VerifiedBackup, data_path}};

#[derive(Clone, Copy)]
enum Principal { User, Group }

fn principal(name: &[u8], kind: Principal) -> Option<u32> {
    let name = CString::new(name).ok()?;
    let mut buffer = vec![0_u8; 1024];
    loop {
        // The initialized result and its strings are only read on success
        // while the per-lookup buffer is alive.
        let (status, identity) = unsafe {
            let bytes = buffer.as_mut_ptr().cast();
            match kind {
                Principal::User => {
                    let mut record = std::mem::MaybeUninit::<libc::passwd>::uninit();
                    let mut found = std::ptr::null_mut();
                    let status = libc::getpwnam_r(name.as_ptr(), record.as_mut_ptr(), bytes, buffer.len(), &mut found);
                    (status, (status == 0 && !found.is_null()).then(|| (*found).pw_uid))
                }
                Principal::Group => {
                    let mut record = std::mem::MaybeUninit::<libc::group>::uninit();
                    let mut found = std::ptr::null_mut();
                    let status = libc::getgrnam_r(name.as_ptr(), record.as_mut_ptr(), bytes, buffer.len(), &mut found);
                    (status, (status == 0 && !found.is_null()).then(|| (*found).gr_gid))
                }
            }
        };
        if status != libc::ERANGE || buffer.len() >= 128 * 1024 { return identity; }
        let size = buffer.len() * 2;
        buffer.resize(size, 0);
    }
}

fn stage_io(error: io::Error) -> Error { Error::io("stage restore data and metadata", error) }

fn swap_io(error: io::Error) -> Error { Error::io("move restore data", error) }

struct Metadata {
    path: PathBuf,
    uid: Option<u32>,
    gid: Option<u32>,
    owner: Vec<u8>,
    group: Vec<u8>,
    mode: u32,
    mtime: Option<SystemTime>,
    kind: EntryType,
}

fn number(bytes: &[u8]) -> Result<Option<u32>, Error> {
    if bytes == b"-1" { return Ok(None); }
    let value = std::str::from_utf8(bytes).ok().and_then(|value| value.parse::<u32>().ok())
        .ok_or_else(|| Error::new("Invalid archive ownership metadata"))?;
    Ok((value != u32::MAX).then_some(value))
}

fn timestamp(value: f64) -> Result<SystemTime, Error> {
    let duration = Duration::try_from_secs_f64(value.abs()).ok();
    duration.and_then(|duration| {
        if value.is_sign_negative() { SystemTime::UNIX_EPOCH.checked_sub(duration) }
        else { SystemTime::UNIX_EPOCH.checked_add(duration) }
    }).ok_or_else(|| Error::new("Invalid archive modification time"))
}

fn set_time(path: &Path, time: SystemTime) -> Result<(), Error> {
    let path = CString::new(path.as_os_str().as_bytes()).map_err(|_| Error::new("Invalid archive metadata path"))?;
    let (seconds, nanos) = match time.duration_since(SystemTime::UNIX_EPOCH) {
        Ok(duration) => (i128::from(duration.as_secs()), i64::from(duration.subsec_nanos())),
        Err(error) => {
            let duration = error.duration();
            let seconds = i128::from(duration.as_secs());
            let nanos = i64::from(duration.subsec_nanos());
            if nanos == 0 { (-seconds, 0) } else { (-seconds - 1, 1_000_000_000 - nanos) }
        }
    };
    let stamp = libc::timespec {
        tv_sec: seconds.try_into().map_err(|_| Error::new("Invalid archive modification time"))?,
        tv_nsec: nanos,
    };
    let times = [stamp; 2];
    // Both checked path and timestamps are alive during the syscall. This
    // does not require opening a file after a hardlink set its mode to 000.
    if unsafe { libc::utimensat(libc::AT_FDCWD, path.as_ptr(), times.as_ptr(), libc::AT_SYMLINK_NOFOLLOW) } != 0 {
        return Err(stage_io(io::Error::last_os_error()));
    }
    Ok(())
}

impl Metadata {
    fn read(member: &mut Entry<'_, File>) -> Result<Self, Error> {
        let path = data_path(&member.path_bytes())?;
        let kind = member.header().entry_type();
        let mode = member.header().mode().map_err(stage_io)? & 0o7777;
        let mut owner = member.header().username_bytes().unwrap_or_default().to_vec();
        let mut group = member.header().groupname_bytes().unwrap_or_default().to_vec();
        let hdr_uid = member.header().uid().map_err(stage_io)?;
        let hdr_gid = member.header().gid().map_err(stage_io)?;
        let mut uid = u32::try_from(hdr_uid).ok().filter(|value| *value != u32::MAX);
        let mut gid = u32::try_from(hdr_gid).ok().filter(|value| *value != u32::MAX);
        let mut seconds = None;
        if let Some(fields) = member.pax_extensions().map_err(stage_io)? {
            for field in fields {
                let field = field.map_err(stage_io)?;
                match field.key_bytes() {
                    b"uid" => uid = number(field.value_bytes())?,
                    b"gid" => gid = number(field.value_bytes())?,
                    b"uname" => owner = field.value_bytes().to_vec(),
                    b"gname" => group = field.value_bytes().to_vec(),
                    b"mtime" if !kind.is_symlink() => {
                        seconds = Some(field.value().ok().and_then(|value| value.parse::<f64>().ok())
                            .ok_or_else(|| Error::new("Invalid archive modification time"))?);
                    }
                    _ => (),
                }
            }
        }
        let mtime = if kind.is_symlink() { None } else {
            Some(timestamp(match seconds {
                Some(value) => value,
                None => member.header().mtime().map_err(stage_io)? as f64,
            })?)
        };
        Ok(Self { path, uid, gid, owner, group, mode, mtime, kind })
    }

    fn apply(self, destination: &Path) -> Result<(), Error> {
        let path = destination.join(self.path);
        // Python restores ownership only when effective uid is zero.
        if unsafe { libc::geteuid() } == 0 {
            let uid = principal(&self.owner, Principal::User).or(self.uid);
            let gid = principal(&self.group, Principal::Group).or(self.gid);
            if self.kind.is_symlink() { lchown(&path, uid, gid) } else { chown(&path, uid, gid) }.map_err(stage_io)?;
        }
        if !self.kind.is_symlink() {
            // Staging is private and the complete graph has already been
            // validated. Never open a symbolic-link leaf for metadata.
            if let Some(mtime) = self.mtime {
                set_time(&path, mtime)?;
            }
            fs::set_permissions(&path, Permissions::from_mode(self.mode)).map_err(stage_io)?;
        }
        Ok(())
    }
}

pub(crate) fn stage(backup: &VerifiedBackup<'_>, destination: &Path) -> Result<(), Error> {
    backup.stage_at(destination)?;
    let mut archive = Archive::new(File::open(backup.data_tar()).map_err(stage_io)?);
    let mut directories = Vec::new();
    for member in archive.entries().map_err(stage_io)? {
        let metadata = Metadata::read(&mut member.map_err(stage_io)?)?;
        if metadata.kind.is_dir() { directories.push(metadata); }
        else { metadata.apply(destination)?; }
    }
    // Restrictive directory modes must not impede preparing their children.
    directories.sort_by(|left, right| right.path.cmp(&left.path));
    for directory in directories { directory.apply(destination)?; }
    Ok(())
}

fn children(path: &Path) -> Result<Vec<OsString>, Error> {
    let mut names = fs::read_dir(path).map_err(swap_io)?
        .map(|entry| entry.map(|entry| entry.file_name()))
        .collect::<Result<Vec<_>, _>>().map_err(swap_io)?;
    names.sort_unstable();
    Ok(names)
}

fn rename(from: &Path, to: &Path) -> Result<(), Error> {
    let src = CString::new(from.as_os_str().as_bytes()).map_err(|_| Error::new("Invalid restore source name"))?;
    let dst = CString::new(to.as_os_str().as_bytes()).map_err(|_| Error::new("Invalid restore destination name"))?;
    // Checked strings remain live through the Linux call. A surprise
    // writer cannot turn a reversible rename into an overwrite.
    if unsafe { libc::renameat2(libc::AT_FDCWD, src.as_ptr(), libc::AT_FDCWD, dst.as_ptr(), libc::RENAME_NOREPLACE) } != 0 {
        return Err(swap_io(io::Error::last_os_error()));
    }
    Ok(())
}

pub(crate) struct TreeSwap {
    live: PathBuf,
    directory: PathBuf,
    old: Vec<OsString>,
    new: Vec<OsString>,
}

impl TreeSwap {
    pub(crate) fn create(live: &Path, identity: &str) -> Result<Self, Error> {
        let directory = live.join(format!(".galaris-restore-{identity}"));
        fs::DirBuilder::new().mode(0o700).create(&directory).map_err(swap_io)?;
        Ok(Self { live: live.to_owned(), directory, old: Vec::new(), new: Vec::new() })
    }

    pub(crate) fn prepare(&self, backup: &VerifiedBackup<'_>) -> Result<(), Error> {
        fs::DirBuilder::new().mode(0o700).create(self.directory.join("old")).map_err(swap_io)?;
        stage(backup, &self.directory.join("new"))
    }

    pub(crate) fn install(&mut self, before_first_new: impl FnOnce() -> Result<(), Error>) -> Result<(), Error> {
        for name in children(&self.live)? {
            if name == "files" || Some(name.as_os_str()) == self.directory.file_name() { continue; }
            rename(&self.live.join(&name), &self.directory.join("old").join(&name))?;
            self.old.push(name);
        }
        before_first_new()?;
        for name in children(&self.directory.join("new"))? {
            if name == "files" || Some(name.as_os_str()) == self.directory.file_name() {
                return Err(Error::new("Reserved restore data path"));
            }
            rename(&self.directory.join("new").join(&name), &self.live.join(&name))?;
            self.new.push(name);
        }
        Ok(())
    }

    pub(crate) fn reverse(&mut self) -> Result<(), Error> {
        while let Some(name) = self.new.last() {
            rename(&self.live.join(name), &self.directory.join("new").join(name))?;
            self.new.pop();
        }
        while let Some(name) = self.old.last() {
            rename(&self.directory.join("old").join(name), &self.live.join(name))?;
            self.old.pop();
        }
        Ok(())
    }

    pub(crate) fn cleanup(&self) -> Result<(), Error> {
        fs::remove_dir_all(&self.directory).map_err(|error| Error::io("remove restore data staging", error))
    }
}
