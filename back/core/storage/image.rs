use super::disk;
use sha2::{Digest, Sha256};
use sqlx::PgConnection;
use std::{io::Read, path::Path};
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

    let key = disk::file_key(file_id);
    if manifest.storage_key != key {
        return Err(ImageReadError::InvalidContent);
    }
    let mut expected_digest = [0; 32];
    hex::decode_to_slice(&manifest.sha256, &mut expected_digest)
        .map_err(|_| ImageReadError::InvalidContent)?;

    let root = disk::root(root, manifest.store_id).map_err(|_| ImageReadError::Unavailable)?;
    let file = disk::open_file(&root, key.as_bytes()).map_err(|_| ImageReadError::Unavailable)?;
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

#[cfg(test)]
#[path = "tests/image/mod.rs"]
mod tests;
