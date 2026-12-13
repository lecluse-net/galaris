//! A composition-owned observer of newly accepted native messages.
//!
//! The observer sees the source transaction, never an eventually delivered
//! socket notice. It can write an outbox record but must not publish any
//! external effect, commit, or recurse into Messenger admission.

use std::sync::OnceLock;

use futures_util::future::BoxFuture;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

#[derive(Clone, Copy)]
pub(crate) struct NewMessage {
    pub room: Uuid,
    pub message: Uuid,
}

pub(crate) type Observer = for<'db, 'tx> fn(
    &'db mut Transaction<'tx, Postgres>,
    NewMessage,
) -> BoxFuture<'db, Result<(), sqlx::Error>>;

static OBSERVER: OnceLock<Observer> = OnceLock::new();

/// Application startup may install a single transactional consumer before
/// accepting native messages. An unconfigured consumer has no side effects.
pub(crate) fn install(observer: Observer) -> Result<(), &'static str> {
    OBSERVER
        .set(observer)
        .map_err(|_| "A native Messenger transaction observer is already registered")
}

pub(super) async fn publish(
    db: &mut Transaction<'_, Postgres>,
    message: NewMessage,
) -> Result<(), sqlx::Error> {
    #[cfg(test)]
    if let Ok(observer) = TEST_OBSERVER.try_with(|observer| *observer) {
        return observer(db, message).await;
    }
    match OBSERVER.get() {
        Some(observer) => observer(db, message).await,
        None => Ok(()),
    }
}

#[cfg(test)]
tokio::task_local! {
    static TEST_OBSERVER: Observer;
}

#[cfg(test)]
pub(crate) async fn with_test_observer<T>(
    observer: Observer,
    task: impl std::future::Future<Output = T>,
) -> T {
    TEST_OBSERVER.scope(observer, task).await
}
