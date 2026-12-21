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
    pub(crate) async fn stage(&self, max_bytes: u64) -> Result<StagedFile, DiskError> {
        let store = self.id;
        let path = self.path.clone();
        let file = tokio::task::spawn_blocking(move || anonymous_stage(&root(&path, store)?))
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
    pub(crate) async fn publish(self, disk: DiskIdentity, id: Uuid) -> Result<(), DiskError> {
        self.link(disk, id).await?.retain();
        Ok(())
    }

    /// Only for fresh UUIDs registered by this outer transaction. No existing
    /// object (including a matching, previously published file) can be adopted.
    pub(crate) async fn commit_uploads<E: From<sqlx::Error>>(
        tx: sqlx::Transaction<'_, sqlx::Postgres>,
        uploads: impl IntoIterator<Item = (Self, DiskIdentity, Uuid)>,
        storage_error: impl FnOnce(DiskError) -> E,
    ) -> Result<(), E> {
        let mut pending = Vec::new();
        for (stage, disk, id) in uploads {
            match stage.link(disk, id).await {
                Ok(link) => pending.push(link),
                Err(error) => {
                    discard(pending.into_iter().map(PendingLink::retain).collect()).await;
                    return Err(storage_error(error));
                }
            }
        }
        finish(pending, tx.commit()).await?;
        Ok(())
    }

    async fn link(mut self, disk: DiskIdentity, id: Uuid) -> Result<PendingLink, DiskError> {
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
            let link = Link { source, shard, id };
            if let Err(error) = link.shard.sync_all() {
                link.discard();
                return Err(error.into());
            }
            Ok(PendingLink(Some(link)))
        })
        .await
        .map_err(|_| DiskError::Unavailable)?
    }
}

// Keep both descriptors open so the name cannot be confused with a reused
// inode, and cleanup never has to resolve the store path a second time.
struct Link {
    source: File,
    shard: File,
    id: Uuid,
}

impl Link {
    fn discard(self) {
        let result = self.source.metadata().map_err(DiskError::Io).and_then(|identity| {
            unlink_same_entry(&self.shard, &self.id.to_string(), &identity)
        });
        if !matches!(result, Ok(true)) {
            tracing::warn!(file_id = %self.id, "Could not discard uncommitted file");
        }
    }
}

struct PendingLink(Option<Link>);

impl PendingLink {
    fn retain(mut self) -> Link {
        self.0.take().expect("pending link")
    }
}

impl Drop for PendingLink {
    fn drop(&mut self) {
        // Cancellation before COMMIT, including a detached blocking link task.
        if let Some(link) = self.0.take() {
            if let Ok(runtime) = tokio::runtime::Handle::try_current() {
                runtime.spawn_blocking(move || link.discard());
            } else {
                link.discard();
            }
        }
    }
}

async fn discard(links: Vec<Link>) {
    if !links.is_empty()
        && tokio::task::spawn_blocking(move || links.into_iter().for_each(Link::discard))
            .await
            .is_err()
    {
        tracing::warn!("Uncommitted file cleanup interrupted");
    }
}

async fn finish(
    pending: Vec<PendingLink>,
    commit: impl Future<Output = Result<(), sqlx::Error>>,
) -> Result<(), sqlx::Error> {
    // Disarm before polling COMMIT. Cancellation or an ambiguous response
    // from here on must preserve bytes that may now have committed owners.
    let links: Vec<_> = pending.into_iter().map(PendingLink::retain).collect();
    if let Err(error) = commit.await {
        let code = error.as_database_error().and_then(|db| db.code());
        if matches!(code.as_deref(), Some("40001" | "40P01"))
            || code.is_some_and(|code| code.starts_with("23"))
        {
            discard(links).await;
        } else if !links.is_empty() {
            tracing::warn!("Upload commit outcome uncertain, retaining files");
        }
        return Err(error);
    }
    Ok(())
}

#[cfg(test)]
#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and a disposable file store"]
async fn postgres_staged_upload_preserves_uncertain_commits_and_prior_links() {
    use std::fs;

    let pool = sqlx::PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test"
    );
    let store = Uuid::new_v4();
    let path = std::path::PathBuf::from(std::env::var_os("GALARIS_FILE_ROOT").unwrap())
        .join(store.to_string());
    fs::create_dir(&path).unwrap();
    fs::write(path.join(".store-uuid"), store.to_string()).unwrap();
    let disk = || DiskIdentity { path: path.clone(), id: store };
    let stage = async |bytes: &[u8]| {
        let mut file = disk().stage(128).await.unwrap();
        file.write(bytes).await.unwrap();
        file
    };
    let previous = Uuid::new_v4();
    let pending = stage(b"original").await.link(disk(), previous).await.unwrap();
    let uncertain = finish(vec![pending], async {
        Err(sqlx::Error::Io(io::ErrorKind::ConnectionReset.into()))
    }).await;
    assert!(matches!(uncertain, Err(sqlx::Error::Io(_))));
    let original = path.join(file_key(previous));
    assert_eq!(fs::read(&original).unwrap(), b"original");

    let fresh = Uuid::new_v4();
    // Only fill the isolated 32 MiB tmpfs supplied to the unit container.
    let mount = path.parent().unwrap().to_str().unwrap();
    assert!(fs::read_to_string("/proc/mounts").unwrap().lines().any(|line| {
        let mut fields = line.split_whitespace();
        fields.nth(1) == Some(mount) && fields.next() == Some("tmpfs")
    }));
    let chunk = vec![1_u8; 1024 * 1024];
    let mut large = disk().stage(33 * 1024 * 1024).await.unwrap();
    let result: Result<(), DiskError> = async {
        for _ in 0..33 {
            large.write(&chunk).await?;
        }
        large.publish(disk(), fresh).await
    }.await;
    assert!(matches!(result, Err(DiskError::Io(ref e)) if e.raw_os_error() == Some(libc::ENOSPC)),
        "expected the isolated store to run out of space, got {result:?}");
    assert!(!path.join(file_key(fresh)).exists());
    assert_eq!(fs::read(&original).unwrap(), b"original");

    let mut limited = disk().stage(chunk.len() as u64).await.unwrap();
    limited.write(&chunk).await.unwrap();
    assert!(matches!(limited.write(b"x").await, Err(DiskError::Mismatch)));
    assert!(matches!(limited.publish(disk(), fresh).await, Err(DiskError::Mismatch)));
    assert!(!path.join(file_key(fresh)).exists());

    let uploads = [
        (stage(b"partial").await, disk(), fresh),
        (stage(b"conflict").await, disk(), previous),
    ];
    let result = StagedFile::commit_uploads(pool.begin().await.unwrap(), uploads, |e| e).await;
    assert!(matches!(result, Err(DiskError::Io(ref e)) if e.kind() == io::ErrorKind::AlreadyExists));
    assert!(!path.join(file_key(fresh)).exists());
    assert_eq!(fs::read(&original).unwrap(), b"original");

    let pending = stage(b"discard").await.link(disk(), fresh).await.unwrap();
    let replaced = path.join(file_key(fresh));
    fs::remove_file(&replaced).unwrap();
    fs::write(&replaced, b"another owner").unwrap();
    discard(vec![pending.retain()]).await;
    assert_eq!(fs::read(&replaced).unwrap(), b"another owner");
    fs::remove_dir_all(&path).unwrap();
}
