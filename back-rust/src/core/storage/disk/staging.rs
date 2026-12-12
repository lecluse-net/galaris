//! Incoming bytes stay anonymous until the domain rechecks its write authority.
//! Dropping the handle, including during cancellation, discards unlinked bytes.

use super::*;
use tokio::io::AsyncWriteExt;

pub(crate) struct StagedFile {
    source: tokio::fs::File,
    store: Uuid,
    limit: u64,
    size: u64,
    digest: Sha256,
    complete: bool,
}

impl DiskIdentity {
    pub(crate) async fn stage(self, max_bytes: u64) -> Result<StagedFile, DiskError> {
        let store = self.id;
        let file = tokio::task::spawn_blocking(move || anonymous_stage(&root(&self.path, store)?))
            .await
            .map_err(|_| DiskError::Unavailable)??;
        Ok(StagedFile {
            source: tokio::fs::File::from_std(file),
            store,
            limit: max_bytes,
            size: 0,
            digest: Sha256::new(),
            complete: true,
        })
    }
}

impl StagedFile {
    pub(crate) fn size(&self) -> u64 {
        self.size
    }

    pub(crate) fn sha256(&self) -> String {
        hex::encode(self.digest.clone().finalize())
    }

    pub(crate) async fn write(&mut self, chunk: &[u8]) -> Result<(), DiskError> {
        if !self.complete {
            return Err(DiskError::Mismatch);
        }
        // A canceled or partially written chunk permanently invalidates the stage.
        self.complete = false;
        if chunk.len() as u64 > self.limit - self.size {
            return Err(DiskError::Mismatch);
        }
        self.source.write_all(chunk).await?;
        self.digest.update(chunk);
        self.size += chunk.len() as u64;
        self.complete = true;
        Ok(())
    }

    /// Reopen the private inode read-only with a separate offset so a decoder
    /// cannot change the pending bytes, digest, or position of the writer.
    pub(crate) async fn reader(&mut self) -> Result<File, DiskError> {
        if !self.complete {
            return Err(DiskError::Mismatch);
        }
        self.source.flush().await?;
        let path = format!("/proc/self/fd/{}", self.source.as_raw_fd());
        let reader = File::open(path)?;
        if reader.metadata()?.len() != self.size {
            return Err(DiskError::Mismatch);
        }
        Ok(reader)
    }

    /// The caller reselects the store inside the registration transaction.
    /// Use a fresh server-generated UUID. This operation never replaces a file.
    pub(crate) async fn publish(mut self, disk: DiskIdentity, id: Uuid) -> Result<(), DiskError> {
        if self.store != disk.id || !self.complete {
            return Err(DiskError::Mismatch);
        }
        self.source.flush().await?;
        let source = self.source.into_std().await;
        let size = self.size;
        tokio::task::spawn_blocking(move || {
            let root = root(&disk.path, disk.id)?;
            let info = source.metadata()?;
            if !info.is_file()
                || info.len() != size
                || info.nlink() != 0
                || info.dev() != root.metadata()?.dev()
            {
                return Err(DiskError::Mismatch);
            }
            source.sync_all()?;
            let simple = id.simple().to_string();
            let shard = open_shard(&open_shard(&root, &simple[..2])?, &simple[2..4])?;
            let name = CString::new(id.to_string()).expect("UUID is ASCII");
            link_anonymous(&source, &shard, &name)?;
            shard.sync_all()?;
            Ok(())
        })
        .await
        .map_err(|_| DiskError::Unavailable)?
    }
}
