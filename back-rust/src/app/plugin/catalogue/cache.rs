//! Persist the exact signed index in the Python-compatible per-origin cache.

use std::{
    fs::{self, DirBuilder, File, OpenOptions},
    io::{self, Read, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

use chrono::{DateTime, Utc};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::{InvalidIndex, MAX_INDEX_BYTES, SIGNATURE_BYTES, VerifiedIndex};

#[derive(Debug)]
pub(in crate::app::plugin) enum CacheError {
    Io(io::Error),
    Invalid(InvalidIndex),
}

impl From<io::Error> for CacheError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl std::fmt::Display for CacheError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(error) => write!(formatter, "Plugin catalogue cache I/O failed: {error}"),
            Self::Invalid(error) => write!(formatter, "Invalid signed plugin catalogue cache: {error:?}"),
        }
    }
}

impl std::error::Error for CacheError {}

pub(in crate::app::plugin) struct CatalogueCache {
    path: PathBuf,
    pub(super) origin: String,
    key: [u8; 32],
}

impl CatalogueCache {
    pub(in crate::app::plugin) fn new(directory: &Path, origin: &str, key: [u8; 32]) -> Self {
        let mut identity = Sha256::new();
        identity.update(origin.trim_end_matches('/'));
        identity.update(b"/");
        identity.update(key);
        Self {
            origin: origin.trim_end_matches('/').to_owned(),
            path: directory.join(".remote").join(hex::encode(identity.finalize())),
            key,
        }
    }

    fn parent(&self) -> &Path {
        self.path.parent().expect("catalogue cache has a parent")
    }

    pub(in crate::app::plugin) fn load(&self) -> Result<Option<VerifiedIndex>, CacheError> {
        if self.parent().is_symlink() {
            return Err(io::Error::other("Invalid catalogue cache directory").into());
        }
        let file = match OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&self.path)
        {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        if !file.metadata()?.is_file() {
            return Err(io::Error::other("Invalid catalogue cache file").into());
        }
        let mut envelope = Vec::new();
        file.take(u64::try_from(SIGNATURE_BYTES + MAX_INDEX_BYTES + 1).expect("bounded size"))
            .read_to_end(&mut envelope)?;
        VerifiedIndex::read(&envelope, &self.key).map(Some).map_err(CacheError::Invalid)
    }

    /// Fetching is done outside the cache lock. Compare again under the lock so
    /// concurrent refreshes and a late response cannot lose a revocation.
    pub(in crate::app::plugin) fn accept(
        &self,
        candidate: &[u8],
        now: impl FnOnce() -> DateTime<Utc>,
    ) -> Result<Option<VerifiedIndex>, CacheError> {
        let Ok(candidate_index) = VerifiedIndex::read(candidate, &self.key) else {
            return self.load();
        };
        DirBuilder::new().mode(0o700).recursive(true).create(self.parent())?;
        if self.parent().is_symlink() {
            return Err(io::Error::other("Invalid catalogue cache directory").into());
        }
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(self.path.with_extension("lock"))?;
        if !lock.metadata()?.is_file() {
            return Err(io::Error::other("Invalid catalogue cache lock").into());
        }
        lock.lock()?;
        let previous = self.load()?;
        if !candidate_index.supersedes(previous.as_ref(), now()) {
            return Ok(previous);
        }
        self.save(candidate)?;
        Ok(Some(candidate_index))
    }

    fn save(&self, envelope: &[u8]) -> Result<(), CacheError> {
        let temporary = self.parent().join(format!(".index-{}", Uuid::new_v4()));
        let mut target = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temporary)?;
        let result = (|| {
            target.write_all(envelope)?;
            target.sync_all()?;
            fs::rename(&temporary, &self.path)?;
            File::open(self.parent())?.sync_all()
        })();
        if result.is_err() {
            let _ = fs::remove_file(temporary);
        }
        result.map_err(CacheError::from)
    }
}
