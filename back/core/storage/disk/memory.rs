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
        let (marker, raw) = sqlx::query_as(SQL.as_str()).fetch_one(&mut *db).await?;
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

#[cfg(test)]
include!("../tests/disk/memory/cases.rs");
