use sqlx::{Acquire, PgConnection};
use uuid::Uuid;

/// Run potentially blocking diagnostic writes below an already validated
/// business transition. Lock or statement failures only roll back the scope.
pub(crate) async fn observe(
    db: &mut PgConnection,
    correlation: Uuid,
    observation: impl for<'a> AsyncFnOnce(&'a mut PgConnection) -> Result<(), sqlx::Error>,
) {
    let result = async {
        let mut savepoint = db.begin().await?;
        // Keep the caller's PostgreSQL settings. Journal lock conflicts are
        // handled at the affected rows, independently of elapsed time.
        match observation(&mut savepoint).await {
            Ok(()) => savepoint.commit().await,
            Err(error) => {
                if savepoint.rollback().await.is_err() {
                    tracing::warn!(%correlation, "Could not roll back failed incident observation");
                }
                Err(error)
            }
        }
    }
    .await;
    if result.is_err() {
        tracing::warn!(%correlation, "Could not persist incident observation");
    }
}
