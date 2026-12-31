use std::{cell::RefCell, sync::LazyLock};
use crate::core::{events::Events, store::Invalidation};
use futures_util::future::BoxFuture;
use sqlx::PgPool;

type AccessObservation = BoxFuture<'static, Result<(), Box<dyn std::error::Error + Send + Sync>>>;

/// Composed by the application; receives a committed user change or a global access change.
#[derive(Clone, Copy)]
pub struct UserAccessObserver(pub fn(PgPool, Option<i32>) -> AccessObservation);

pub async fn notify_access_changed(
    observer: Option<UserAccessObserver>,
    pool: &PgPool,
    user_id: Option<i32>,
) {
    if let Some(UserAccessObserver(observe)) = observer
        && observe(pool.clone(), user_id).await.is_err()
    {
        // Never fail a committed mutation or disclose SQL/contextual values from the observer.
        tracing::warn!(?user_id, "User access observer failed after commit");
    }
}

pub const ACCOUNT_INVALIDATING: &str = "user.account_invalidating";
pub const MEMBERSHIP_INVALIDATING: &str = "user.membership_invalidating";

/// Subscribers only contribute invalidations. Store publishes them with the
/// transaction and refreshes the local caches after a successful commit.
pub static INVALIDATIONS: LazyLock<Events<RefCell<Vec<Invalidation>>>> =
    LazyLock::new(Events::default);

pub fn account_invalidations() -> Vec<Invalidation> {
    let changes = RefCell::new(vec![Invalidation::tables(&["users", "agent_groups"])]);
    INVALIDATIONS.emit(ACCOUNT_INVALIDATING, &changes);
    changes.into_inner()
}

pub fn membership_invalidations(team_changed: bool) -> Vec<Invalidation> {
    let changes = RefCell::new(Vec::new());
    if team_changed {
        changes.borrow_mut().push(Invalidation::tables(&["agent_groups"]));
    }
    INVALIDATIONS.emit(MEMBERSHIP_INVALIDATING, &changes);
    changes.into_inner()
}
