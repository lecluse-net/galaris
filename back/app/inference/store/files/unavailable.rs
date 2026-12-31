//! The installed backend uses Linux. Never substitute path-based I/O on
//! systems without the private storage primitives used by core.storage.
use super::{File, PgPool, StoreError, Uuid};

pub(crate) enum RunDir {}

pub(crate) fn directory(_: Uuid) -> Result<RunDir, StoreError> {
    Err(StoreError::storage())
}

pub(crate) async fn prune_orphans(_: &PgPool) -> Result<usize, StoreError> {
    Err(StoreError::storage())
}

#[cfg(test)]
pub(crate) fn cleanup_test_run(_: Uuid) {}

impl RunDir {
    pub(crate) fn existing(_: Uuid) -> Result<Self, StoreError> {
        Err(StoreError::storage())
    }

    pub(crate) fn path(&self) -> std::path::PathBuf {
        match *self {}
    }

    pub(crate) fn sync(&self) -> Result<(), StoreError> {
        match *self {}
    }

    pub(crate) fn open(&self, _: &str, _: bool) -> Result<Option<File>, StoreError> {
        match *self {}
    }

    pub(crate) fn reserve(&self, _: u64) -> Result<(), StoreError> {
        match *self {}
    }

    pub(super) fn publish(&self, _: &str, _: &[u8]) -> Result<(), StoreError> {
        match *self {}
    }
}
