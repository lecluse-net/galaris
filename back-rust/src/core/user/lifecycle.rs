use futures_util::future::BoxFuture;
use sqlx::PgPool;

type AccessObservation = BoxFuture<'static, Result<(), Box<dyn std::error::Error + Send + Sync>>>;

/// Composed by the application; receives a committed user change or a global access change.
#[derive(Clone, Copy)]
pub(crate) struct UserAccessObserver(pub fn(PgPool, Option<i32>) -> AccessObservation);

pub(crate) async fn notify_access_changed(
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
