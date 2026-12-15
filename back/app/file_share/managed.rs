//! An agent's private managed files. A canonical URI does not grant access.
use std::path::Path;

use sha2::{Digest, Sha256};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::core::storage::{DiskError, DiskIdentity, file_key};

const MAX_BYTES: usize = 100_000_000;
mod passages;
mod semantic;
pub(crate) use semantic::Search;
pub(crate) use passages::{text_source,source_id};
pub(crate) use passages::search;

#[derive(Debug)]
pub(crate) enum ManagedError {
    Invalid,
    Unavailable,
    Database(sqlx::Error),
    Storage(DiskError),
}

impl From<sqlx::Error> for ManagedError {
    fn from(error: sqlx::Error) -> Self {
        Self::Database(error)
    }
}

impl From<DiskError> for ManagedError {
    fn from(error: DiskError) -> Self {
        match error {
            DiskError::Database(error) => Self::Database(error),
            DiskError::Unavailable => Self::Unavailable,
            DiskError::Mismatch => Self::Invalid,
            other => Self::Storage(other),
        }
    }
}

pub(crate) fn file_id(uri: &str) -> Option<Uuid> {
    let locator = uri.strip_prefix("file://")?;
    let id: Uuid = locator.parse().ok()?;
    (locator == id.to_string()).then_some(id)
}

async fn limit(db: &mut Transaction<'_, Postgres>) -> Result<usize, ManagedError> {
    let raw: Option<Option<String>> = sqlx::query_scalar(
        "SELECT value FROM public.params WHERE name='MEMORY_RESOURCE_MAX_BYTES'",
    )
    .fetch_optional(&mut **db)
    .await?;
    Ok(raw
        .flatten()
        .and_then(|value| value.trim().parse::<usize>().ok())
        .filter(|value| *value >= 1024)
        .unwrap_or(MAX_BYTES)
        .min(MAX_BYTES))
}

pub(crate) struct Create<'a> {
    /// Server-generated stable effect identity, not a caller-supplied filename.
    pub id: Uuid,
    pub agent_id: i32,
    pub name: &'a str,
    pub media_type: &'a str,
    pub content: Vec<u8>,
}

/// A domain that already holds effect authority can publish a private file.
/// File Share owns the registry and alias in the same transaction as the caller's receipt.
pub(crate) async fn create(
    db: &mut Transaction<'_, Postgres>,
    root: &Path,
    input: Create<'_>,
) -> Result<String, ManagedError> {
    let Create {
        id,
        agent_id,
        name,
        media_type,
        content,
    } = input;
    if name.is_empty()
        || name.trim() != name
        || name.chars().count() > 512
        || name.contains(['/', '\\'])
        || matches!(name, "." | "..")
        || name.chars().any(char::is_control)
        || media_type.len() > 255
        || !media_type.split_once('/').is_some_and(|(first, second)| {
            !first.is_empty()
                && !second.is_empty()
                && media_type
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"!#$&^_.+-/".contains(&b))
        })
        || content.len() > limit(db).await?
    {
        return Err(ManagedError::Invalid);
    }
    if sqlx::query_scalar::<_, i32>(
        "SELECT a.id FROM public.agents a JOIN public.users u ON u.id=a.user_id
         WHERE a.id=$1 AND a.deleted_at IS NULL AND u.is_active FOR SHARE OF a,u",
    )
    .bind(agent_id)
    .fetch_optional(&mut **db)
    .await?
    .is_none()
    {
        return Err(ManagedError::Unavailable);
    }
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(format!("galaris.managed-file:{id}"))
        .execute(&mut **db)
        .await?;
    let digest: [u8; 32] = Sha256::digest(&content).into();
    let size = content.len() as i64;
    let key = file_key(id);
    let alias = format!("agent-file://{agent_id}/{id}");
    let encoded = hex::encode(digest);
    let existing: Option<bool> = sqlx::query_scalar(
        "SELECT COALESCE(o.agent_id=$2,false) AND f.backend='disk' AND f.storage_key=$3
          AND f.deleted_at IS NULL AND f.purged_at IS NULL AND f.name=$4
          AND f.media_type=$5 AND f.size_bytes=$6 AND f.sha256=$7 AND EXISTS (
              SELECT 1 FROM public.file_aliases a WHERE a.uri=$8 AND a.file_id=f.id
          ) FROM public.files f LEFT JOIN public.file_owners o ON o.file_id=f.id WHERE f.id=$1 FOR SHARE OF f"
    ).bind(id).bind(agent_id).bind(&key).bind(name).bind(media_type).bind(size)
        .bind(&encoded).bind(&alias).fetch_optional(&mut **db).await?;
    if existing == Some(false) {
        return Err(ManagedError::Invalid);
    }
    let disk = DiskIdentity::select(&mut *db, root).await?;
    disk.publish(id, content, digest).await?;
    if existing.is_none() {
        sqlx::query(
            "INSERT INTO public.files (id,name,original_name,media_type,size_bytes,sha256,backend,storage_key)
             VALUES($1,$2,$2,$3,$4,$5,'disk',$6)"
        ).bind(id).bind(name).bind(media_type).bind(size).bind(&encoded).bind(&key).execute(&mut **db).await?;
        sqlx::query("INSERT INTO public.file_owners(id,file_id,agent_id) VALUES($1,$2,$3)")
            .bind(Uuid::new_v4())
            .bind(id)
            .bind(agent_id)
            .execute(&mut **db)
            .await?;
        sqlx::query("INSERT INTO public.file_aliases(id,file_id,uri) VALUES($1,$2,$3)")
            .bind(Uuid::new_v4())
            .bind(id)
            .bind(alias)
            .execute(&mut **db)
            .await?;
    }
    Ok(format!("file://{id}"))
}

/// Prove the bytes of a live file directly owned by the agent. Domain aliases
/// are not used as a shortcut for the parent Document/Chat authorization.
pub(crate) async fn prove_owned(
    db: &mut Transaction<'_, Postgres>,
    root: &Path,
    agent: i32,
    file: Uuid,
    size: usize,
    digest: [u8; 32],
    media: &str,
) -> Result<bool, ManagedError> {
    if size == 0 || size > MAX_BYTES {
        return Ok(false);
    }
    let matches: Option<bool> = sqlx::query_scalar(
        "SELECT f.backend='disk' AND f.storage_key=$3 AND f.size_bytes=$4 AND f.sha256=$5
         AND f.media_type=$6 FROM public.files f JOIN public.file_owners o ON o.file_id=f.id
         JOIN public.file_agent_access access ON access.file_id=f.id AND access.agent_id=o.agent_id
         WHERE f.id=$1 AND o.agent_id=$2 AND f.deleted_at IS NULL AND f.purged_at IS NULL
         FOR SHARE OF f,o",
    )
    .bind(file)
    .bind(agent)
    .bind(file_key(file))
    .bind(size as i64)
    .bind(hex::encode(digest))
    .bind(media)
    .fetch_optional(&mut **db)
    .await?;
    if matches != Some(true) {
        return Ok(false);
    }
    let disk = DiskIdentity::select(&mut *db, root).await?;
    Ok(disk.verify(file, size, digest).await?)
}

pub(crate) struct ManagedDownload {
    pub file: tokio::fs::File,
    pub name: String,
    pub media_type: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(sqlx::FromRow)]
struct DownloadManifest {
    storage_key: String,
    name: String,
    media_type: String,
    size_bytes: i64,
    sha256: String,
}

/// Resolve an independent file for a caller who has already locked the right
/// to manage this agent. Document and Chat aliases never grant this access.
pub(crate) async fn open_owned(
    db: &mut Transaction<'_, Postgres>,
    root: &Path,
    agent_id: i32,
    id: Uuid,
) -> Result<ManagedDownload, ManagedError> {
    let manifest = sqlx::query_as::<_, DownloadManifest>(
        "SELECT f.storage_key, f.name, f.media_type, f.size_bytes, f.sha256
         FROM public.file_owners o JOIN public.files f ON f.id=o.file_id
         JOIN public.file_agent_access access ON access.file_id=f.id AND access.agent_id=o.agent_id
         WHERE o.file_id=$1 AND o.agent_id=$2 AND f.backend='disk'
           AND f.deleted_at IS NULL AND f.purged_at IS NULL
         FOR SHARE OF o, f",
    )
    .bind(id)
    .bind(agent_id)
    .fetch_optional(&mut **db)
    .await?
    .ok_or(ManagedError::Unavailable)?;
    let size = u64::try_from(manifest.size_bytes).map_err(|_| ManagedError::Unavailable)?;
    if manifest.storage_key != file_key(id) {
        return Err(ManagedError::Unavailable);
    }
    let file = DiskIdentity::select(db, root)
        .await?
        .open_for_stream(id, size)
        .await?;
    Ok(ManagedDownload {
        file: tokio::fs::File::from_std(file),
        name: manifest.name,
        media_type: manifest.media_type,
        size,
        sha256: manifest.sha256,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn managed_references_do_not_accept_paths_or_uri_extensions() {
        let id = Uuid::new_v4();
        assert_eq!(file_id(&format!("file://{id}")), Some(id));
        for uri in [
            "file://".to_owned(),
            format!("file:///{}", id),
            format!("file://{id}?x=true"),
            format!("file://{id}#fragment"),
            format!("https://example.invalid/{id}"),
        ] {
            assert!(file_id(&uri).is_none());
        }
    }
}

/// Resolve a private file under the caller's current ownership. Keep the
/// manifest locked until the consuming mutation commits.
pub(crate) async fn owned_digest(
    db: &mut Transaction<'_, Postgres>,
    agent: i32,
    file: Uuid,
    max: usize,
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT f.sha256 FROM public.files f JOIN public.file_owners o ON o.file_id=f.id
         JOIN public.file_agent_access access ON access.file_id=f.id AND access.agent_id=o.agent_id
         WHERE f.id=$1 AND o.agent_id=$2 AND f.backend='disk' AND f.storage_key=$3
           AND f.deleted_at IS NULL AND f.purged_at IS NULL AND f.size_bytes BETWEEN 1 AND $4
         FOR SHARE OF f,o",
    )
    .bind(file)
    .bind(agent)
    .bind(file_key(file))
    .bind(max as i64)
    .fetch_optional(&mut **db)
    .await
}
