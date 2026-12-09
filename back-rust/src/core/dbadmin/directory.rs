use std::{
    collections::BTreeMap,
    ffi::{CString, OsStr, OsString},
    fs::{self, DirBuilder, File, OpenOptions},
    io::{self, Write},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::{
            ffi::OsStrExt,
            fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
        },
    },
    path::{Path, PathBuf},
};

use serde::Serialize;
use uuid::Uuid;

use super::DbAdminError;

pub(super) fn publish(
    destination: &Path,
    label: &str,
    write: impl FnOnce(&Path) -> Result<(), DbAdminError>,
) -> Result<(), DbAdminError> {
    let name = destination.file_name().ok_or_else(|| {
        DbAdminError::Plan(format!("{label} requires a destination directory name"))
    })?;
    let parent = parent_directory(destination);
    let destination = parent.join(name);
    let already_exists = || DbAdminError::Plan(format!("{label} destination already exists"));

    match fs::symlink_metadata(&destination) {
        Ok(_) => return Err(already_exists()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(io_error(label, "inspect the destination", &error)),
    }

    let staging = stage(parent, label)?;
    let result = write(&staging).and_then(|()| {
        rename_directory(None, &staging, &destination, false).map_err(|error| {
            if error.kind() == io::ErrorKind::AlreadyExists {
                already_exists()
            } else {
                io_error(label, "publish the directory", &error)
            }
        })
    });
    if let Err(failure) = result {
        return Err(discard(&staging, failure));
    }
    Ok(())
}

pub(super) type ManagedEntries = BTreeMap<OsString, ManagedEntry>;

pub(super) enum ManagedEntry {
    File,
    Directory(ManagedEntries),
}

pub(super) fn update(
    destination: &Path,
    label: &str,
    inspect: impl FnOnce(&Path) -> Result<ManagedEntries, DbAdminError>,
    write: impl FnOnce(&Path) -> Result<(), DbAdminError>,
) -> Result<(), DbAdminError> {
    let name = destination.file_name().ok_or_else(|| {
        DbAdminError::Plan(format!("{label} requires a destination directory name"))
    })?;
    let parent = parent_directory(destination);
    let destination = parent.join(name);
    let lock = lock_parent(&destination, label, true)?;
    let original = fs::symlink_metadata(&destination)
        .map_err(|error| io_error(label, "inspect the existing destination", &error))?;
    if !original.is_dir() {
        return Err(DbAdminError::Plan(format!(
            "{label} destination must be a managed directory"
        )));
    }
    let entries = inspect(&destination)?;
    validate_entries(&destination, &entries, label)?;

    let staging = stage(parent, label)?;
    if let Err(failure) = write(&staging).and_then(|()| {
        rename_directory(Some(&lock), &staging, &destination, true)
            .map_err(|error| io_error(label, "exchange directories", &error))
    }) {
        return Err(discard(&staging, failure));
    }

    // The exchanged directory is still available for rollback. Recheck it
    // before committing in case an editor did not hold the DbAdmin lock.
    let result = (|| {
        let displaced = fs::symlink_metadata(&staging)
            .map_err(|error| io_error(label, "inspect the displaced export", &error))?;
        if (displaced.dev(), displaced.ino()) != (original.dev(), original.ino()) {
            return Err(DbAdminError::Plan(format!(
                "{label} destination changed during update"
            )));
        }
        validate_entries(&staging, &entries, label)?;
        lock.sync_all()
            .map_err(|error| io_error(label, "commit the directory exchange", &error))
    })();
    if let Err(failure) = result {
        if let Err(error) = rename_directory(Some(&lock), &staging, &destination, true) {
            return Err(DbAdminError::Plan(format!(
                "{failure}; could not restore the previous destination ({error}); preserved {}",
                staging.display()
            )));
        }
        let failure = match lock.sync_all() {
            Ok(()) => failure,
            Err(error) => {
                DbAdminError::Plan(format!("{failure}; could not sync the rollback ({error})"))
            }
        };
        return Err(discard(&staging, failure));
    }

    // Unlink only paths claimed by the previous manifest. A late foreign
    // file can prevent cleanup, but can never be removed recursively here.
    remove_managed(
        &lock,
        staging.file_name().expect("staging has a name"),
        &entries,
    )
    .map_err(|error| {
        DbAdminError::Plan(format!(
            "{label} was updated; could not clean up previous export {} ({error})",
            staging.display()
        ))
    })
}

pub(super) fn lock_parent(path: &Path, label: &str, exclusive: bool) -> Result<File, DbAdminError> {
    let parent = File::open(parent_directory(path))
        .map_err(|error| io_error(label, "open the parent directory", &error))?;
    // Lock the stable parent inode, not the directory being exchanged.
    if exclusive {
        parent.lock()
    } else {
        parent.lock_shared()
    }
    .map_err(|error| io_error(label, "lock the parent directory", &error))?;
    Ok(parent)
}

fn parent_directory(path: &Path) -> &Path {
    path.parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

fn stage(parent: &Path, label: &str) -> Result<PathBuf, DbAdminError> {
    let path = parent.join(format!(".dbadmin-{}", Uuid::new_v4()));
    create_directory(&path)
        .map_err(|error| io_error(label, "create the staging directory", &error))?;
    Ok(path)
}

fn discard(path: &Path, failure: DbAdminError) -> DbAdminError {
    match fs::remove_dir_all(path) {
        Ok(()) => failure,
        Err(error) => DbAdminError::Plan(format!(
            "{failure}; could not remove the staging directory ({error})"
        )),
    }
}

fn validate_entries(
    path: &Path,
    entries: &ManagedEntries,
    label: &str,
) -> Result<(), DbAdminError> {
    let invalid = |path: &Path| {
        DbAdminError::Plan(format!(
            "{label} contains an unmanaged or changed path {}",
            path.display()
        ))
    };
    let mut count = 0;
    for entry in
        fs::read_dir(path).map_err(|error| io_error(label, "list export contents", &error))?
    {
        let entry = entry.map_err(|error| io_error(label, "inspect an export entry", &error))?;
        let kind = entry
            .file_type()
            .map_err(|error| io_error(label, "inspect an export entry", &error))?;
        match entries.get(&entry.file_name()) {
            Some(ManagedEntry::File) if kind.is_file() => {}
            Some(ManagedEntry::Directory(children)) if kind.is_dir() => {
                validate_entries(&entry.path(), children, label)?;
            }
            _ => return Err(invalid(&entry.path())),
        }
        count += 1;
    }
    if count != entries.len() {
        return Err(invalid(path));
    }
    Ok(())
}

fn remove_managed(parent: &File, name: &OsStr, entries: &ManagedEntries) -> io::Result<()> {
    let name = CString::new(name.as_bytes())?;
    // Open each directory relative to an already-open parent without
    // following symlinks. Cleanup stays inside the displaced directory tree.
    let fd = unsafe {
        libc::openat(
            parent.as_raw_fd(),
            name.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // The descriptor was just opened and is uniquely owned here.
    let current = unsafe { File::from_raw_fd(fd) };
    for (child, kind) in entries {
        match kind {
            ManagedEntry::File => unlink_at(&current, &CString::new(child.as_bytes())?, 0)?,
            ManagedEntry::Directory(children) => remove_managed(&current, child, children)?,
        }
    }
    unlink_at(parent, &name, libc::AT_REMOVEDIR)
}

fn unlink_at(parent: &File, name: &CString, flags: i32) -> io::Result<()> {
    // The descriptor and the file name remain live for the system call.
    if unsafe { libc::unlinkat(parent.as_raw_fd(), name.as_ptr(), flags) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

pub(super) fn create_directory(path: &Path) -> io::Result<()> {
    DirBuilder::new().mode(0o700).create(path)
}

pub(super) fn sync_directory(path: &Path) -> io::Result<()> {
    File::open(path)?.sync_all()
}

pub(super) fn write_json(path: &Path, contents: &impl Serialize) -> Result<(), DbAdminError> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .map_err(|error| io_error("DbAdmin export", "create the JSON fragment", &error))?;
    serde_json::to_writer_pretty(&mut file, contents).map_err(|error| {
        DbAdminError::Plan(format!("Cannot write a DbAdmin JSON fragment ({error})"))
    })?;
    file.write_all(b"\n")
        .and_then(|()| file.sync_all())
        .map_err(|error| io_error("DbAdmin export", "finish the JSON fragment", &error))
}

fn io_error(label: &str, action: &str, error: &io::Error) -> DbAdminError {
    DbAdminError::Plan(format!("{label} could not {action} ({error})"))
}

#[cfg(target_os = "linux")]
fn rename_directory(
    parent: Option<&File>,
    source: &Path,
    destination: &Path,
    exchange: bool,
) -> io::Result<()> {
    let path = |path: &Path| {
        let name = match parent {
            Some(_) => path.file_name().ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "Missing export directory name")
            })?,
            None => path.as_os_str(),
        };
        CString::new(name.as_bytes()).map_err(io::Error::from)
    };
    let source = path(source)?;
    let destination = path(destination)?;
    let parent = parent.map_or(libc::AT_FDCWD, AsRawFd::as_raw_fd);
    let flags = if exchange {
        libc::RENAME_EXCHANGE
    } else {
        libc::RENAME_NOREPLACE
    };
    // Both paths remain valid C strings until renameat2 returns.
    let result =
        unsafe { libc::renameat2(parent, source.as_ptr(), parent, destination.as_ptr(), flags) };
    match result {
        0 => Ok(()),
        _ => Err(io::Error::last_os_error()),
    }
}

#[cfg(not(target_os = "linux"))]
fn rename_directory(
    _parent: Option<&File>,
    _source: &Path,
    _destination: &Path,
    _exchange: bool,
) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "Atomic directory publication requires Linux",
    ))
}
