use std::{
    ffi::CString,
    fs::File,
    io::Read,
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::ffi::OsStrExt,
    },
    path::{Component, Path},
};

use sha2::{Digest, Sha256};
use sqlx::PgConnection;
use uuid::Uuid;

pub(crate) struct ImmutableImage {
    pub(crate) bytes: Vec<u8>,
    pub(crate) media_type: &'static str,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ImageReadError {
    Unavailable,
    TooLarge,
    UnsupportedMedia,
    InvalidContent,
    Storage,
}

#[derive(sqlx::FromRow)]
struct Manifest {
    store_id: Uuid,
    storage_key: String,
    media_type: String,
    size_bytes: i64,
    sha256: String,
}

/// Read a live file whose domain has already authorized the exact reference.
/// Storage checks identity and may refuse the read. It does not grant access to a file UUID.
pub(crate) async fn read_immutable_image(
    db: &mut PgConnection,
    root: &Path,
    file_id: Uuid,
    max_bytes: usize,
) -> Result<ImmutableImage, ImageReadError> {
    let manifest = sqlx::query_as::<_, Manifest>(
        "SELECT store.id AS store_id, file.storage_key, file.media_type, file.size_bytes, file.sha256
         FROM public.files file
         JOIN public.file_stores store ON store.code = file.backend
         WHERE file.id = $1 AND file.backend = 'disk'
           AND file.deleted_at IS NULL AND file.purged_at IS NULL",
    )
    .bind(file_id)
    .fetch_optional(db)
    .await
    .map_err(|_| ImageReadError::Storage)?
    .ok_or(ImageReadError::Unavailable)?;

    let root = root.to_path_buf();
    tokio::task::spawn_blocking(move || read_image(&root, file_id, &manifest, max_bytes))
        .await
        .map_err(|_| ImageReadError::Storage)?
}

fn read_image(
    root: &Path,
    file_id: Uuid,
    manifest: &Manifest,
    max_bytes: usize,
) -> Result<ImmutableImage, ImageReadError> {
    let size = usize::try_from(manifest.size_bytes).map_err(|_| ImageReadError::InvalidContent)?;
    if size > max_bytes {
        return Err(ImageReadError::TooLarge);
    }
    let media_type = match manifest
        .media_type
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
    {
        value if value.eq_ignore_ascii_case("image/png") => "image/png",
        value if value.eq_ignore_ascii_case("image/jpeg") => "image/jpeg",
        _ => return Err(ImageReadError::UnsupportedMedia),
    };

    let simple = file_id.simple().to_string();
    let key = format!("{}/{}/{file_id}", &simple[..2], &simple[2..4]);
    if manifest.storage_key != key {
        return Err(ImageReadError::InvalidContent);
    }
    let mut expected_digest = [0; 32];
    hex::decode_to_slice(&manifest.sha256, &mut expected_digest)
        .map_err(|_| ImageReadError::InvalidContent)?;

    if !root.is_absolute() || root.components().any(|part| part == Component::ParentDir) {
        return Err(ImageReadError::Unavailable);
    }
    let root = open_path(
        libc::AT_FDCWD,
        root.as_os_str().as_bytes(),
        libc::O_PATH | libc::O_DIRECTORY,
        0,
    )?;
    let marker = open_file(&root, b".store-uuid")?;
    let mut marker_value = String::new();
    // The marker is a UUID with optional surrounding whitespace. Refuse oversized markers.
    marker
        .take(65)
        .read_to_string(&mut marker_value)
        .map_err(|_| ImageReadError::Unavailable)?;
    if marker_value.len() > 64 || marker_value.trim() != manifest.store_id.to_string() {
        return Err(ImageReadError::Unavailable);
    }

    let file = open_file(&root, key.as_bytes())?;
    if file
        .metadata()
        .map_err(|_| ImageReadError::Unavailable)?
        .len()
        != size as u64
    {
        return Err(ImageReadError::InvalidContent);
    }
    let read_limit = size.checked_add(1).ok_or(ImageReadError::TooLarge)?;
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(read_limit)
        .map_err(|_| ImageReadError::Storage)?;
    file.take(read_limit as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| ImageReadError::Unavailable)?;
    if bytes.len() != size || Sha256::digest(&bytes)[..] != expected_digest {
        return Err(ImageReadError::InvalidContent);
    }
    let signature: &[u8] = if media_type == "image/png" {
        b"\x89PNG\r\n\x1a\n"
    } else {
        b"\xff\xd8\xff"
    };
    if !bytes.starts_with(signature) {
        return Err(ImageReadError::InvalidContent);
    }
    Ok(ImmutableImage { bytes, media_type })
}

fn open_file(root: &File, name: &[u8]) -> Result<File, ImageReadError> {
    let file = open_path(
        root.as_raw_fd(),
        name,
        libc::O_RDONLY | libc::O_NONBLOCK | libc::O_NOCTTY,
        libc::RESOLVE_BENEATH | libc::RESOLVE_NO_XDEV,
    )?;
    if !file
        .metadata()
        .map_err(|_| ImageReadError::Unavailable)?
        .is_file()
    {
        return Err(ImageReadError::Unavailable);
    }
    Ok(file)
}

fn open_path(
    directory: i32,
    path: &[u8],
    flags: i32,
    resolve: u64,
) -> Result<File, ImageReadError> {
    let path = CString::new(path).map_err(|_| ImageReadError::Unavailable)?;
    // SAFETY: Linux open_how consists of unsigned integers and accepts zeroed fields.
    let mut how: libc::open_how = unsafe { std::mem::zeroed() };
    how.flags = (flags | libc::O_CLOEXEC) as u64;
    how.resolve = resolve | libc::RESOLVE_NO_SYMLINKS | libc::RESOLVE_NO_MAGICLINKS;
    // Resolve the complete path in one kernel operation. Neither a changed shard
    // nor a symlink can send the bounded read outside this directory descriptor.
    let descriptor = unsafe {
        libc::syscall(
            libc::SYS_openat2,
            directory,
            path.as_ptr(),
            &how,
            std::mem::size_of_val(&how),
        )
    };
    if descriptor < 0 {
        return Err(ImageReadError::Unavailable);
    }
    // The successful syscall returned a new descriptor owned by this function.
    Ok(unsafe { File::from_raw_fd(descriptor as i32) })
}

#[cfg(test)]
mod tests;
