//! Resolve and lock an approved portrait source in the caller's transaction.
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::{
    app::{agent::{configuration::PortraitResource, directory::DirectoryError}, file_share::providers::document},
    core::storage::{configured_file_root, read_immutable_file},
};

struct Portrait {
    file: Uuid,
    document: Option<Uuid>,
}

pub(crate) fn resolve(uri: &str) -> Option<Box<dyn PortraitResource>> {
    let source = if let Some(file) = super::managed::file_id(uri) {
        Portrait { file, document: None }
    } else {
        let (document, file) = super::attachment_ids(uri)?;
        Portrait { file, document: Some(document) }
    };
    Some(Box::new(source))
}

#[async_trait::async_trait]
impl PortraitResource for Portrait {
    async fn lock_digest(
        &self, tx: &mut Transaction<'_, Postgres>, caller: i32, manager: i32,
    ) -> Result<String, DirectoryError> {
        match self.document {
            Some(id) => document::lock_owned_image_with_digest(
                tx, id, self.file, caller, manager, None,
            ).await.map(|row| row.map(|(_, digest)| digest)),
            None => super::managed::owned_digest(tx, caller, self.file).await,
        }
        .map_err(|_| DirectoryError::Storage)?
        .ok_or(DirectoryError::Forbidden)
    }

    async fn read_locked(
        &self, tx: &mut Transaction<'_, Postgres>,
    ) -> Result<Vec<u8>, DirectoryError> {
        read_immutable_file(
            tx, &configured_file_root().ok_or(DirectoryError::Storage)?, self.file,
        ).await.map_err(|_| DirectoryError::Forbidden)
    }
}
