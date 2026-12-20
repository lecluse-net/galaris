//! Resolve a whole import or export manifest under the parent document lock.
//! A retained revision can still refer to an inactive attachment.
use super::*;
use crate::core::storage::{self, DiskError, DiskIdentity};

#[derive(sqlx::FromRow)]
pub(in crate::app::document) struct File {
    id: Uuid,
    pub name: String,
    pub media_type: String,
    pub size_bytes: i64,
    pub memory_item_id: Option<Uuid>,
    pub storage_key: String,
    pub sha256: String,
}

pub(in crate::app::document) async fn lock(
    db: &mut PgConnection,
    document: Uuid,
    user: i32,
    agent: Option<i32>,
    entries: &[Entry],
) -> Result<BTreeMap<Uuid, File>, sqlx::Error> {
    if entries.is_empty() {
        return Ok(BTreeMap::new());
    }
    let rows: Vec<File> = sqlx::query_as(
        "SELECT a.id,a.memory_item_id,f.name,f.media_type,f.size_bytes,f.storage_key,f.sha256
         FROM public.document_attachments a JOIN public.files f ON f.id=a.id
         WHERE a.document_id=$1 AND a.id=ANY($2) AND f.backend='disk'
           AND f.deleted_at IS NULL AND f.purged_at IS NULL
           AND EXISTS (SELECT FROM public.file_context_access r
                       WHERE r.file_id=a.id AND r.in_document AND (r.user_id=$3 OR r.agent_id=$4))
         ORDER BY a.id FOR SHARE OF a,f",
    )
    .bind(document)
    .bind(entries.iter().map(|item| item.id).collect::<Vec<_>>())
    .bind(agent.is_none().then_some(user))
    .bind(agent)
    .fetch_all(db)
    .await?;
    Ok(rows.into_iter().map(|file| (file.id, file)).collect())
}

pub(in crate::app::document) struct Volume {
    disk: DiskIdentity,
    limit: i64,
}

impl Volume {
    pub(in crate::app::document) async fn select(db: &mut PgConnection) -> Result<Self, DiskError> {
        let root = storage::configured_file_root().ok_or(DiskError::Unavailable)?;
        let (disk, quota) = DiskIdentity::select_with_limit(db, &root).await?;
        Ok(Self {
            disk,
            limit: storage::parse_resource_limit(quota),
        })
    }

    pub(in crate::app::document) async fn read(&self, file: &File) -> Result<Vec<u8>, DiskError> {
        if file.storage_key != storage::file_key(file.id)
            || !(0..=self.limit).contains(&file.size_bytes)
        {
            return Err(DiskError::Mismatch);
        }
        self.disk
            .read_verified(file.id, file.size_bytes as u64, &file.sha256)
            .await
    }
}
