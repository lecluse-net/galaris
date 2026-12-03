//! Read-only byte witnesses for a locked domain-owned historical projection.

use std::{fs::File, io, path::Path};

use crate::{disk::canonical_uuid, migration_disk};

fn open(root: &Path, directories: &[&str], id: &str) -> io::Result<Option<File>> {
    let Some(root) = migration_disk::optional(migration_disk::root(root))? else { return Ok(None) };
    let Some(directory) = migration_disk::descendant(&root, directories, false)? else { return Ok(None) };
    migration_disk::optional(migration_disk::regular(&directory, id))
}

/// Hash the canonical native attachment address without materializing its
/// bytes in memory. The caller must establish membership and owner scope from
/// the source manifest. A UUID or a successful byte read conveys no access.
pub fn attachment_sha256(file_root: &Path, id: &str) -> Result<String, String> {
    if !canonical_uuid(id) {
        return Err("Invalid native attachment identity".into());
    }
    let legacy = open(Path::new("/data/memory"), &[&id[..2]], id)
        .map_err(|error| format!("Open the historical attachment source: {error}"))?;
    let file = match legacy {
        Some(file) => file,
        None => open(file_root, &[&id[..2], &id[2..4]], id)
            .map_err(|error| format!("Open the mounted attachment source: {error}"))?
            .ok_or("Missing native attachment bytes")?,
    };
    migration_disk::fingerprint(file, u64::MAX)
        .map(|witness| witness.sha256)
        .map_err(|error| format!("Read the native attachment fingerprint: {error}"))
}
