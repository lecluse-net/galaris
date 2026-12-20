//! Native resource bytes for an authorized revision without inline content.
use super::*;
use std::path::PathBuf;

/// Only an absent legacy locator allows the immutable store to take over.
/// An unsafe path, a foreign volume or corrupt bytes must remain an error.
pub(crate) async fn read_memory_resource(
    db: &mut PgConnection,
    id: Uuid,
    expected_hash: &str,
) -> Result<Vec<u8>, DiskError> {
    let limit = if let Some(path) = std::env::var_os("GALARIS_MEMORY_ROOT").map(PathBuf::from) {
        static SQL: LazyLock<String> = LazyLock::new(|| format!(
            "SELECT (SELECT id FROM public.file_stores WHERE code='memory-legacy'), ({RESOURCE_LIMIT_SQL})"
        ));
        let (marker, raw) = sqlx::query_as(&SQL).fetch_one(&mut *db).await?;
        let limit = parse_resource_limit(raw).max(DEFAULT_RESOURCE_LIMIT);
        let hash = expected_hash.to_owned();
        let data = tokio::task::spawn_blocking(move || {
            legacy_bytes(&path, marker, id, &hash, limit as u64)
        })
        .await
        .map_err(|_| DiskError::Unavailable)??;
        if let Some(bytes) = data {
            return Ok(bytes);
        }
        Some(limit)
    } else {
        None
    };
    let path = super::super::configured_file_root().ok_or(DiskError::Unavailable)?;
    read_managed(db, &path, id, limit, Some(expected_hash)).await
}

fn legacy_bytes(
    path: &Path,
    marker: Option<Uuid>,
    id: Uuid,
    hash: &str,
    limit: u64,
) -> Result<Option<Vec<u8>>, DiskError> {
    let dir = match open_root(path) {
        Err(DiskError::Io(error))
            if error.kind() == io::ErrorKind::NotFound && marker.is_none() =>
        {
            return Ok(None);
        }
        result => result?,
    };
    if marker.is_some() && legacy_marker(&dir)? != marker {
        return Err(DiskError::Mismatch);
    }
    let name = id.to_string();
    let file = match open_file(&dir, format!("{}/{name}", &name[..2]).as_bytes()) {
        Err(DiskError::Io(error)) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        result => result?,
    };
    let metadata = file.metadata()?;
    if metadata.len() > limit || metadata.nlink() != 1 {
        return Err(DiskError::Mismatch);
    }
    read_verified(file, metadata.len(), hash).map(Some)
}

#[test]
fn legacy_memory_resource_rejects_mismatches_and_unsafe_paths() {
    use std::{fs, os::unix::fs::symlink};
    let root = std::env::temp_dir().join(Uuid::new_v4().to_string());
    let id = Uuid::new_v4();
    let marker = Uuid::new_v4();
    let payload = b"\0\xffrevision";
    let hash = hex::encode(Sha256::digest(payload));
    let shard = root.join(&id.to_string()[..2]);
    let path = shard.join(id.to_string());
    fs::create_dir_all(&shard).unwrap();
    let read = |marker, limit| legacy_bytes(&root, marker, id, &hash, limit);
    assert!(read(None, 100).unwrap().is_none());
    fs::write(&path, payload).unwrap();
    assert_eq!(read(None, 100).unwrap().unwrap(), payload);
    assert!(matches!(read(Some(marker), 100), Err(DiskError::Mismatch)));
    fs::write(root.join(".memory-store-uuid"), marker.to_string()).unwrap();
    assert_eq!(read(Some(marker), 100).unwrap().unwrap(), payload);
    assert!(matches!(read(Some(marker), 1), Err(DiskError::Mismatch)));
    fs::write(&path, b"corrupted").unwrap();
    assert!(matches!(read(Some(marker), 100), Err(DiskError::Mismatch)));
    fs::remove_file(&path).unwrap();
    fs::write(root.join("other"), payload).unwrap();
    symlink(root.join("other"), path).unwrap();
    assert!(read(Some(marker), 100).is_err());
    fs::remove_dir_all(root).unwrap();
}
