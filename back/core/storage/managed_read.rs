//! Open a registered immutable disk file after its owning domain authorizes it.

use std::{
    collections::HashMap,
    fs::File,
    io::{self, Read, Seek},
    path::Path,
};

use galaris_database::{Error, PgConnection, Row, query};
use sha2::{Digest, Sha256};

use crate::{disk::canonical_uuid, migration_disk};

const FILE_ROOT: &str = "/data/files";

#[derive(Clone, PartialEq, Eq)]
pub struct RegisteredFile {
    id: String,
    volume: String,
    storage_key: String,
    sha256: String,
    pub name: String,
    pub size: u64,
}

/// Canonical display names are independent of byte availability or retention.
/// Callers have already authorized the referring resource, not just its UUID.
pub async fn registered_names(
    db: &mut PgConnection,
    ids: &[String],
) -> Result<HashMap<String, String>, Error> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    query("SELECT id::text, name FROM public.files WHERE id = ANY($1::text[]::uuid[])")
        .bind(ids)
        .try_map(|row| Ok((row.try_get::<String, _>(0)?, row.try_get::<String, _>(1)?)))
        .fetch_all(db)
        .await
        .map(|rows| rows.into_iter().collect())
}

pub async fn registered(db: &mut PgConnection, id: &str) -> Result<Option<RegisteredFile>, Error> {
    if !canonical_uuid(id) {
        return Ok(None);
    }
    query(
        "SELECT f.id::text, f.name, f.storage_key, f.size_bytes, f.sha256, s.id::text AS volume
         FROM public.files f JOIN public.file_stores s ON s.code = f.backend
         WHERE f.id = $1::text::uuid AND f.backend = 'disk'
           AND f.deleted_at IS NULL AND f.purged_at IS NULL",
    )
    .bind(id)
    .try_map(|row| {
        Ok(RegisteredFile {
            id: row.try_get("id")?,
            volume: row.try_get("volume")?,
            storage_key: row.try_get("storage_key")?,
            sha256: row.try_get("sha256")?,
            name: row.try_get("name")?,
            size: u64::try_from(row.try_get::<i64, _>("size_bytes")?)
                .map_err(|_| Error::Protocol("invalid managed file size".to_owned()))?,
        })
    })
    .fetch_optional(db)
    .await
}

/// Hold the existing managed registry row inside the caller's write
/// transaction. This pins identity and liveness but does not grant file access.
pub async fn lock_registered(db: &mut PgConnection, id: &str) -> Result<bool, Error> {
    if !canonical_uuid(id) {
        return Ok(false);
    }
    Ok(galaris_database::query_scalar::<_, bool>(
        "SELECT true FROM public.files WHERE id=$1::text::uuid AND backend='disk'
         AND deleted_at IS NULL AND purged_at IS NULL FOR SHARE",
    )
    .bind(id)
    .fetch_optional(db)
    .await?
    .is_some())
}

impl RegisteredFile {
    /// Path-independent integrity identity for a bounded downstream receipt.
    pub fn expected_sha256(&self) -> &str {
        &self.sha256
    }

    /// Bind marker verification and the byte open to the same directory
    /// descriptor. Neither a request nor the database supplies a path.
    pub fn open(&self) -> io::Result<File> {
        let id = &self.id;
        if !canonical_uuid(id) || self.storage_key != format!("{}/{}/{id}", &id[..2], &id[2..4]) {
            return Err(io::Error::other("invalid managed file identity"));
        }
        let root = open_bound(Path::new(FILE_ROOT), &self.volume)?;
        let directory = migration_disk::descendant(&root, &[&id[..2], &id[2..4]], false)?
            .ok_or(io::ErrorKind::NotFound)?;
        let file = migration_disk::regular(&directory, id)?;
        if file.metadata()?.len() != self.size {
            return Err(io::Error::other("managed file length changed"));
        }
        Ok(file)
    }

    /// Validate the complete immutable file without materializing it in a
    /// Vec. Keep the same opened inode for the caller's byte stream.
    pub fn open_verified(&self, maximum: u64) -> io::Result<File> {
        if self.size > maximum {
            return Err(io::Error::other("managed file exceeds the read limit"));
        }
        let mut file = self.open()?;
        let mut source = (&mut file).take(self.size.saturating_add(1));
        let mut digest = Sha256::new();
        let mut chunk = [0u8; 64 * 1024];
        let mut length = 0u64;
        loop {
            let count = source.read(&mut chunk)?;
            if count == 0 {
                break;
            }
            digest.update(&chunk[..count]);
            length += count as u64;
        }
        if length != self.size || format!("{:x}", digest.finalize()) != self.sha256 {
            return Err(io::Error::other(
                "managed file failed integrity verification",
            ));
        }
        file.rewind()?;
        Ok(file)
    }

    /// Check the full digest when materializing a deliberately small source.
    pub fn read_bounded(&self, maximum: usize) -> io::Result<Vec<u8>> {
        if self.size > maximum as u64 {
            return Err(io::Error::other("managed file exceeds the read limit"));
        }
        let mut bytes = Vec::new();
        self.open()?
            .take(self.size.saturating_add(1))
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 != self.size || format!("{:x}", Sha256::digest(&bytes)) != self.sha256
        {
            return Err(io::Error::other(
                "managed file failed integrity verification",
            ));
        }
        Ok(bytes)
    }
}

pub(super) fn open_bound(path: &Path, volume: &str) -> io::Result<File> {
    if !path.is_absolute() || !canonical_uuid(volume) {
        return Err(io::Error::other("invalid managed file volume identity"));
    }
    let root = migration_disk::root(path)?;
    let mut identity = String::new();
    migration_disk::regular(&root, ".store-uuid")?
        .take(129)
        .read_to_string(&mut identity)?;
    if identity.len() > 128 || identity.trim() != volume {
        return Err(io::Error::other("managed file volume changed"));
    }
    Ok(root)
}
