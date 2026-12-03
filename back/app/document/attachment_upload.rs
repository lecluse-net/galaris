//! Document-owned transition for publishing a single managed attachment.

use std::collections::{BTreeMap, HashSet};

use galaris_database::{Error, PgConnection, Row, query, query_scalar};
use galaris_storage::managed_write::Published;
use serde_json::{Value, json};

use crate::attachments::{self, Metadata, Reader};

const KEY: &str = "document_attachments";
const MAX_ATTACHMENTS: usize = 50;

#[derive(Debug)]
pub enum Rejection {
    Missing,
    AccessDenied,
    EditDenied,
    TooMany,
    Changed,
    Database(Error),
}

impl From<Error> for Rejection {
    fn from(error: Error) -> Self {
        Self::Database(error)
    }
}

/// Check the live write grant and the number of active attachments before
/// reading the upload body. The publication transaction repeats both checks.
pub async fn preflight(
    db: &mut PgConnection,
    subject: Reader,
    document: &str,
) -> Result<(), Rejection> {
    require_write(db, subject, document).await?;
    check_count(attachments::manifest(db, document, false).await?.len())
}

async fn require_write(
    db: &mut PgConnection,
    subject: Reader,
    document: &str,
) -> Result<(), Rejection> {
    match attachments::permitted(db, subject, document, true).await? {
        Some(true) => Ok(()),
        None => Err(Rejection::Missing),
        Some(false) => match attachments::permitted(db, subject, document, false).await? {
            Some(true) => Err(Rejection::EditDenied),
            Some(false) => Err(Rejection::AccessDenied),
            None => Err(Rejection::Missing),
        },
    }
}

fn check_count(count: usize) -> Result<(), Rejection> {
    if count >= MAX_ATTACHMENTS {
        Err(Rejection::TooMany)
    } else {
        Ok(())
    }
}

pub struct LockedDocument {
    document: String,
    metadata: Value,
    revision: i32,
    lock_version: i32,
}

/// Lock before rechecking the caller's role and managed actor. The transaction
/// belongs to Storage and rolls back if any participating owner rejects.
pub async fn lock(db: &mut PgConnection, document: &str) -> Result<LockedDocument, Rejection> {
    let row = query(
        "SELECT d.metadata, d.revision, d.lock_version
         FROM public.documents d
         JOIN public.share_configs s ON s.id = d.share_id
           AND s.resource_kind = 'document' AND s.deleted_at IS NULL
         WHERE d.id = $1::text::uuid AND d.deleted_at IS NULL
           AND d.document_format NOT IN ('data', 'dataset', 'process')
           AND NOT EXISTS (SELECT FROM public.dataset_aliases a WHERE a.legacy_document_id = d.id)
         FOR UPDATE OF d FOR SHARE OF s",
    )
    .bind(document)
    .fetch_optional(db)
    .await?
    .ok_or(Rejection::Missing)?;
    Ok(LockedDocument {
        document: document.to_owned(),
        metadata: row.try_get("metadata")?,
        revision: row.try_get("revision")?,
        lock_version: row.try_get("lock_version")?,
    })
}

pub struct Publication {
    pub metadata: Metadata,
    pub alias: String,
}

pub async fn append(
    db: &mut PgConnection,
    mut locked: LockedDocument,
    subject: Reader,
    user: i32,
    file: &Published,
    name: String,
    media_type: String,
) -> Result<Publication, Rejection> {
    let document = &locked.document;
    require_write(db, subject, document).await?;
    let active = attachments::manifest(db, document, false).await?;
    check_count(active.len())?;
    let retained = attachments::manifest(db, document, true).await?;
    let created_at: String = query_scalar(
        r#"SELECT to_char(clock_timestamp() AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"')"#,
    )
    .fetch_one(&mut *db)
    .await?;
    let new = Metadata {
        id: file.id.clone(),
        name,
        media_type,
        size_bytes: file.size,
        created_at,
        memory_item_id: None,
    };
    let record = locked.metadata.as_object_mut().ok_or(Rejection::Changed)?;
    record.insert(
        KEY.to_owned(),
        Value::Array(active.iter().chain([&new]).map(manifest_json).collect()),
    );
    let result = query(
        "UPDATE public.documents SET metadata=$2, lock_version=lock_version+1, updated_at=now(), updated_by=$3
         WHERE id=$1::text::uuid AND deleted_at IS NULL AND revision=$4 AND lock_version=$5",
    )
    .bind(document)
    .bind(locked.metadata)
    .bind(user)
    .bind(locked.revision)
    .bind(locked.lock_version)
    .execute(&mut *db)
    .await?;
    if result.rows_affected() != 1 {
        return Err(Rejection::Changed);
    }
    reconcile_companions(db, document, &active, &retained, &new).await?;
    Ok(Publication {
        alias: format!("document://{document}/attachments/{}", new.id),
        metadata: new,
    })
}

fn manifest_json(entry: &Metadata) -> Value {
    json!({
        "id": entry.id, "name": entry.name, "media_type": entry.media_type,
        "size_bytes": entry.size_bytes, "created_at": entry.created_at,
    })
}

async fn reconcile_companions(
    db: &mut PgConnection,
    document: &str,
    active: &[Metadata],
    retained: &[Metadata],
    new: &Metadata,
) -> Result<(), Rejection> {
    let live: HashSet<_> = active
        .iter()
        .chain([new])
        .map(|entry| entry.id.as_str())
        .collect();
    let targets: BTreeMap<_, _> = retained
        .iter()
        .chain([new])
        .map(|entry| (entry.id.as_str(), live.contains(entry.id.as_str())))
        .collect();
    let (ids, activity): (Vec<_>, Vec<_>) = targets.into_iter().unzip();
    let result = query(
        "INSERT INTO public.document_attachments AS existing (id, document_id, active)
         SELECT member.id::uuid, $1::text::uuid, member.active
         FROM unnest($2::text[], $3::bool[]) AS member(id, active)
         ON CONFLICT(id) DO UPDATE SET active=excluded.active WHERE existing.document_id=excluded.document_id",
    )
    .bind(document)
    .bind(&ids)
    .bind(&activity)
    .execute(&mut *db)
    .await?;
    if result.rows_affected() != ids.len() as u64 {
        return Err(Rejection::Changed);
    }
    query(
        "UPDATE public.document_attachments SET active=false
         WHERE document_id=$1::text::uuid AND active AND NOT (id = ANY($2::text[]::uuid[]))",
    )
    .bind(document)
    .bind(&ids)
    .execute(db)
    .await?;
    Ok(())
}
