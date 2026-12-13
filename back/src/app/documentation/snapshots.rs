//! One source of immutable per-operation views for interactive and background consumers.

use std::{io, path::PathBuf, sync::Arc};

use tokio::sync::{Mutex, OnceCell};

use super::{Corpus, SourceError, corpus::SavedSnapshot, load};

#[derive(Clone)]
pub(crate) struct Snapshots(Arc<Sources>);

struct Sources {
    root: Option<PathBuf>,
    policy: Policy,
}

enum Policy {
    Packaged(OnceCell<Arc<Corpus>>),
    Development(Arc<Mutex<Option<SavedSnapshot>>>),
}

impl Snapshots {
    pub(crate) fn new(is_dev: bool) -> Self {
        Self::with_root(None, is_dev)
    }

    fn with_root(root: Option<PathBuf>, is_dev: bool) -> Self {
        let policy = if is_dev {
            Policy::Development(Arc::default())
        } else {
            Policy::Packaged(OnceCell::new())
        };
        Self(Arc::new(Sources { root, policy }))
    }

    #[cfg(test)]
    pub(crate) fn fixture(root: PathBuf, is_dev: bool) -> Self {
        Self::with_root(Some(root), is_dev)
    }

    pub(crate) async fn current(&self) -> Result<Arc<Corpus>, SourceError> {
        let root = self.0.root.clone();
        match &self.0.policy {
            Policy::Packaged(snapshot) => snapshot
                .get_or_try_init(|| async {
                    tokio::task::spawn_blocking(move || load(root.as_deref()).map(Arc::new))
                        .await
                        .map_err(io::Error::other)?
                })
                .await
                .cloned(),
            Policy::Development(cache) => {
                // Queue on the async lock, not on the blocking filesystem pool.
                // The old Arc remains readable even while new sources are checked.
                let mut saved = cache.clone().lock_owned().await;
                tokio::task::spawn_blocking(move || {
                    super::corpus::reload(root.as_deref(), &mut saved)
                })
                .await
                .map_err(io::Error::other)?
            }
        }
    }
}
