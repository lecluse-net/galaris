//! Bind PostgreSQL to the exact managed file volume that survives it.
use std::{
    ffi::CString,
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom, Write},
    os::{fd::AsRawFd, unix::ffi::OsStrExt},
    path::{Component, Path},
};

use sqlx::PgConnection;
use uuid::Uuid;

use crate::core::dbadmin::{DbAdminError, module_actions::ModuleReconciler};

use super::{
    DiskError,
    disk::{open_file, open_path, open_root},
};

// Shares the PostgreSQL transaction barrier with the historical Python root.
const VOLUME_LOCK: i64 = 4729182036851;
const MARKER: &[u8] = b".store-uuid";
const DRAFT_PREFIX: &str = ".rust-store-identity-";

pub(super) const RECONCILER: ModuleReconciler = ModuleReconciler {
    key: "core.storage.disk_identity",
    depends_on: &[],
    required: true,
    apply: |db| {
        Box::pin(async move {
            // The media backend remains optional until a real store is configured.
            // An explicitly empty, relative or wrong path must not silently skip.
            if let Some(path) = std::env::var_os("GALARIS_FILE_ROOT") {
                ensure_disk_identity(db, Path::new(&path)).await?;
            }
            Ok(())
        })
    },
};

pub(super) async fn lock_volume(db: &mut PgConnection) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(VOLUME_LOCK)
        .execute(db)
        .await?;
    Ok(())
}

async fn ensure_disk_identity(db: &mut PgConnection, path: &Path) -> Result<Uuid, DbAdminError> {
    lock_volume(db).await?;
    let registered: Option<Uuid> =
        sqlx::query_scalar("SELECT id FROM public.file_stores WHERE code='disk' FOR SHARE")
            .fetch_optional(&mut *db)
            .await?;
    let has_file_records = registered.is_none()
        && sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM public.files WHERE backend='disk')",
        )
        .fetch_one(&mut *db)
        .await?;

    let path = path.to_owned();
    let actual = tokio::task::spawn_blocking(move || bind(&path, registered, has_file_records))
        .await
        .map_err(|_| DbAdminError::Message("Managed file volume identity check was interrupted"))?
        .map_err(BindError::diagnostic)?;
    if registered.is_none() {
        sqlx::query("INSERT INTO public.file_stores (id,code) VALUES ($1,'disk')")
            .bind(actual)
            .execute(db)
            .await?;
    }
    Ok(actual)
}

#[derive(Debug)]
enum BindError {
    Replaced,
    Invalid,
    Ambiguous,
    Io(io::Error),
}

impl BindError {
    fn diagnostic(self) -> DbAdminError {
        match self {
            Self::Replaced => DbAdminError::Message(
                "Managed file volume missing or replaced; restore its original mount",
            ),
            Self::Invalid => DbAdminError::Message("Invalid managed file volume identity"),
            Self::Ambiguous => DbAdminError::Message(
                "Unbound managed file volume has files without an established identity",
            ),
            Self::Io(error) => DbAdminError::Plan(format!(
                "Managed file volume identity I/O failed ({:?})",
                error,
            )),
        }
    }
}

impl From<io::Error> for BindError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<DiskError> for BindError {
    fn from(error: DiskError) -> Self {
        match error {
            DiskError::Io(error) => Self::Io(error),
            _ => Self::Invalid,
        }
    }
}

fn bind(path: &Path, registered: Option<Uuid>, has_file_records: bool) -> Result<Uuid, BindError> {
    if !path.is_absolute()
        || path == Path::new("/")
        || path.components().any(|item| item == Component::ParentDir)
    {
        return Err(BindError::Invalid);
    }
    if let Some(registered) = registered {
        // Never mkdir, adopt or rewrite a marker to recover a missing binding.
        super::disk::root(path, registered).map_err(|_| BindError::Replaced)?;
        return Ok(registered);
    }
    let directory = match open_root(path) {
        Ok(directory) => directory,
        Err(DiskError::Io(error)) if error.kind() == io::ErrorKind::NotFound => {
            if has_file_records {
                return Err(BindError::Ambiguous);
            }
            create_root(path)?
        }
        Err(error) => return Err(error.into()),
    };
    match open_file(&directory, MARKER) {
        // Python leaves a canonical marker before committing the registry row.
        Ok(marker) => {
            let mut value = String::new();
            marker.take(65).read_to_string(&mut value)?;
            let id = Uuid::parse_str(value.trim()).map_err(|_| BindError::Invalid)?;
            if value.len() > 64 || value.trim() != id.to_string() {
                return Err(BindError::Invalid);
            }
            directory.sync_all()?;
            return Ok(id);
        }
        Err(DiskError::Io(error)) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    if has_file_records {
        return Err(BindError::Ambiguous);
    }
    publish_marker(&directory)
}

fn create_root(path: &Path) -> Result<File, BindError> {
    let mut parent = open_root(Path::new("/"))?;
    for component in path.components() {
        let Component::Normal(name) = component else {
            continue;
        };
        let name = CString::new(name.as_bytes()).map_err(|_| BindError::Invalid)?;
        // Walk descriptors so a racing symlink cannot redirect a mkdir. Here
        // crossing a mount is legitimate while walking the absolute root path.
        let child = match open_path(
            parent.as_raw_fd(),
            name.as_bytes(),
            libc::O_RDONLY | libc::O_DIRECTORY,
            libc::RESOLVE_BENEATH,
            0,
        ) {
            Ok(child) => child,
            Err(DiskError::Io(error)) if error.kind() == io::ErrorKind::NotFound => {
                if unsafe { libc::mkdirat(parent.as_raw_fd(), name.as_ptr(), 0o750) } != 0 {
                    let error = io::Error::last_os_error();
                    if error.kind() != io::ErrorKind::AlreadyExists {
                        return Err(error.into());
                    }
                }
                let child = open_path(
                    parent.as_raw_fd(),
                    name.as_bytes(),
                    libc::O_RDONLY | libc::O_DIRECTORY,
                    libc::RESOLVE_BENEATH,
                    0,
                )?;
                parent.sync_all()?;
                child
            }
            Err(error) => return Err(error.into()),
        };
        parent = child;
    }
    Ok(parent)
}

fn publish_marker(root: &File) -> Result<Uuid, BindError> {
    use std::os::unix::fs::MetadataExt;

    // Enumerate the opened directory, not the configured path again. A new
    // dedicated filesystem may contain the standard lost+found directory.
    let mut previous_draft = None;
    for result in fs::read_dir(format!("/proc/self/fd/{}", root.as_raw_fd()))? {
        let entry = result?;
        let name = entry.file_name();
        if name == "lost+found" && entry.file_type()?.is_dir() {
            continue;
        }
        let Some(id) = name
            .to_str()
            .and_then(|name| name.strip_prefix(DRAFT_PREFIX))
            .and_then(|tail| tail.strip_suffix(".part"))
            .and_then(|id| {
                Uuid::parse_str(id)
                    .ok()
                    .filter(|parsed| parsed.to_string() == id)
            })
        else {
            return Err(BindError::Ambiguous);
        };
        if previous_draft.replace(id).is_some() {
            return Err(BindError::Ambiguous);
        }
    }
    let id = previous_draft.unwrap_or_else(Uuid::new_v4);
    let name = CString::new(format!("{DRAFT_PREFIX}{id}.part")).expect("ASCII draft name");
    let open_flags = libc::O_RDWR
        | libc::O_NONBLOCK
        | libc::O_NOCTTY
        | if previous_draft.is_none() {
            libc::O_CREAT | libc::O_EXCL
        } else {
            0
        };
    let mut draft = open_path(
        root.as_raw_fd(),
        name.as_bytes(),
        open_flags,
        libc::RESOLVE_BENEATH | libc::RESOLVE_NO_XDEV,
        if previous_draft.is_none() { 0o600 } else { 0 },
    )?;
    let meta = draft.metadata()?;
    if !meta.is_file() || meta.nlink() != 1 || meta.len() > 36 {
        return Err(BindError::Invalid);
    }
    let expected = id.to_string();
    let mut partial = Vec::new();
    (&mut draft).take(37).read_to_end(&mut partial)?;
    if !expected.as_bytes().starts_with(&partial) {
        return Err(BindError::Invalid);
    }
    if partial.len() < expected.len() {
        draft.seek(SeekFrom::Start(partial.len() as u64))?;
        draft.write_all(&expected.as_bytes()[partial.len()..])?;
    }
    draft.sync_all()?;
    let marker = c".store-uuid";
    // Like Python, link atomically without replacing a concurrently added
    // marker. Publish the inode just verified, not a second lookup of its
    // draft name. Named staging works where O_TMPFILE is unsupported.
    let fd = CString::new(format!("/proc/self/fd/{}", draft.as_raw_fd()))
        .expect("descriptor path is ASCII");
    if unsafe {
        libc::linkat(
            libc::AT_FDCWD,
            fd.as_ptr(),
            root.as_raw_fd(),
            marker.as_ptr(),
            libc::AT_SYMLINK_FOLLOW,
        )
    } != 0
    {
        return Err(io::Error::last_os_error().into());
    }
    let linked_draft = open_file(root, name.as_bytes())?.metadata()?;
    if linked_draft.dev() != meta.dev() || linked_draft.ino() != meta.ino() {
        return Err(BindError::Invalid);
    }
    if unsafe { libc::unlinkat(root.as_raw_fd(), name.as_ptr(), 0) } != 0 {
        return Err(io::Error::last_os_error().into());
    }
    root.sync_all()?;
    Ok(id)
}

#[cfg(test)]
#[path = "tests/identity/mod.rs"]
mod tests;
