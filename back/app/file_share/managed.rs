//! An agent's private managed files. A canonical URI does not grant access.
use std::path::Path;

use sha2::{Digest, Sha256};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::core::storage::{self, DiskError, DiskIdentity, FileRegistration, file_key};

mod directory;
pub(crate) use directory::{allowed, authorize_listing, authorize_observation, read, search_names};
mod passages;
mod semantic;
pub(crate) use semantic::Search;
pub(crate) use passages::{source_id, text_source};
pub(crate) use passages::search;

/// Rebind each URI at admission and again before a derived file is published.
/// An attachment requires its own live parent grant, even when its UUID also
/// happens to appear in the agent's private files.
pub(crate) async fn conversion_source(
    db: &mut Transaction<'_, Postgres>,
    root: &Path,
    agent: i32,
    uri: &str,
) -> Result<(Uuid, ManagedDownload), ManagedError> {
    if let Some(id) = file_id(uri) {
        let file = super::downloads::open(db, root, agent, id)
            .await
            .map_err(|_| ManagedError::Unavailable)?;
        return Ok((id, file));
    }
    let requester = crate::app::agent::lock_active_manager(db, agent)
        .await?
        .ok_or(ManagedError::Unavailable)?;
    let (id, expected) = if let Some((parent, id)) = super::attachment_ids(uri) {
        let (entry, digest) =
            crate::app::document::readable_attachment(db, parent, id, agent, requester)
                .await
                .map_err(|_| ManagedError::Unavailable)?;
        (id, Some((Some(entry.name), digest)))
    } else if let Some((id, digest, _)) =
        crate::app::messenger::native_resources::published_attachment(db, agent, requester, uri)
            .await
            .map_err(|_| ManagedError::Unavailable)?
    {
        (id, Some((None, digest)))
    } else {
        let (id, _) = super::downloads::agent_source(db, agent, uri, &axum::http::HeaderMap::new())
            .await
            .map_err(|_| ManagedError::Unavailable)?;
        (id, None)
    };
    let mut file = super::downloads::open(db, root, agent, id)
        .await
        .map_err(|_| ManagedError::Unavailable)?;
    if let Some((name, digest)) = expected {
        if file.sha256 != digest {
            return Err(ManagedError::Unavailable);
        }
        if let Some(name) = name {
            file.name = name;
        }
    }
    Ok((id, file))
}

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

/// Both staged HTTP uploads and agent effects create the same independent
/// file. The owner is visible only with its canonical alias after commit.
pub(super) async fn register(
    db: &mut Transaction<'_, Postgres>,
    agent: i32,
    file: FileRegistration<'_>,
) -> Result<(), sqlx::Error> {
    let alias = format!("agent-file://{agent}/{}", file.id);
    file.register(db, Some(&alias)).await?;
    sqlx::query(
        "INSERT INTO public.file_owners(id,file_id,agent_id) VALUES(gen_random_uuid(),$1,$2)",
    )
    .bind(file.id)
    .bind(agent)
    .execute(&mut **db)
    .await?;
    Ok(())
}

pub(crate) struct Create<'a> {
    /// Server-generated stable effect identity, not a caller-supplied filename.
    pub id: Uuid,
    pub agent_id: i32,
    pub name: &'a str,
    pub media_type: &'a str,
    pub content: Vec<u8>,
}

// File metadata is not the payload. Infer a missing or unusable MIME type
// instead of losing the file. The storage column holds 255 characters.
pub(crate) fn usable_media_type(value: &str) -> Option<&str> {
    let media = value.split(';').next()?.trim();
    let (kind, subtype) = media.split_once('/')?;
    let token = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
    };
    (media.len() <= 255 && token(kind) && token(subtype)).then_some(media)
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
    let name = storage::display_name(name).ok_or(ManagedError::Invalid)?;
    let name = name.as_str();
    let media_type = usable_media_type(media_type)
        .or_else(|| mime_guess::from_path(name).first_raw())
        .unwrap_or("application/octet-stream");
    let (disk, raw_limit) = DiskIdentity::select_with_limit(db, root).await?;
    if content.len() as i64 > storage::parse_resource_limit(raw_limit) {
        return Err(ManagedError::Invalid);
    }
    if crate::app::agent::lock_active_manager(db, agent_id).await?.is_none() {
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
    disk.publish(id, content, digest).await?;
    if existing.is_none() {
        register(db, agent_id, FileRegistration {
            id,
            name,
            media_type,
            size_bytes: size as u64,
            sha256: &encoded,
            created_by: None,
        }).await?;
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
    let Some(source) = owned_manifest(db, agent, file).await? else {
        return Ok(false);
    };
    if source.size_bytes != size as i64 || source.sha256 != hex::encode(digest) || source.media_type != media {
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

async fn owned_manifest(
    db: &mut Transaction<'_, Postgres>,
    agent: i32,
    file: Uuid,
) -> Result<Option<storage::Manifest>, sqlx::Error> {
    sqlx::query_as(
        "SELECT f.name,f.media_type,f.size_bytes,f.sha256
         FROM public.file_owners o JOIN public.files f ON f.id=o.file_id
         JOIN public.file_agent_access access ON access.file_id=f.id AND access.agent_id=o.agent_id
         WHERE o.file_id=$1 AND o.agent_id=$2 AND f.backend='disk' AND f.storage_key=$3
           AND f.deleted_at IS NULL AND f.purged_at IS NULL
         FOR SHARE OF o,f",
    )
    .bind(file)
    .bind(agent)
    .bind(file_key(file))
    .fetch_optional(&mut **db)
    .await
}

/// Return only metadata whose bytes still match the locked immutable file.
pub(crate) async fn verified_owned(
    db: &mut Transaction<'_, Postgres>,
    root: &Path,
    agent: i32,
    file: Uuid,
) -> Result<(u64, String, String), ManagedError> {
    let source = owned_manifest(db, agent, file).await?.ok_or(ManagedError::Unavailable)?;
    let size = usize::try_from(source.size_bytes).map_err(|_| ManagedError::Invalid)?;
    let mut digest = [0; 32];
    if hex::decode_to_slice(&source.sha256, &mut digest).is_err()
        || source.sha256 != hex::encode(digest)
        || !DiskIdentity::select(db, root).await?.verify(file, size, digest).await?
    {
        return Err(ManagedError::Invalid);
    }
    Ok((size as u64, source.sha256, source.media_type))
}

/// Resolve an independent file for a caller who has already locked the right
/// to manage this agent. Document and Chat aliases never grant this access.
pub(crate) async fn open_owned(
    db: &mut Transaction<'_, Postgres>,
    root: &Path,
    agent_id: i32,
    id: Uuid,
) -> Result<ManagedDownload, ManagedError> {
    let manifest = owned_manifest(db, agent_id, id).await?.ok_or(ManagedError::Unavailable)?;
    let size = u64::try_from(manifest.size_bytes).map_err(|_| ManagedError::Unavailable)?;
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
) -> Result<Option<String>, sqlx::Error> {
    Ok(owned_manifest(db, agent, file).await?
        .map(|file| file.sha256))
}
