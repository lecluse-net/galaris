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
        let outcome = async {
            let (previous_lock, previous_statement): (String, String) = sqlx::query_as(
                "SELECT current_setting('lock_timeout'), current_setting('statement_timeout')",
            )
            .fetch_one(&mut *savepoint)
            .await?;
            // Do not weaken limits already introduced by the caller.
            sqlx::query(
                "SELECT set_config(name,
                    (CASE WHEN setting::int = 0 THEN cap ELSE LEAST(setting::int,cap) END)::text || 'ms', true)
                 FROM pg_settings JOIN (VALUES ('lock_timeout',250),('statement_timeout',900)) s(name,cap) USING (name)",
            )
            .execute(&mut *savepoint)
            .await?;
            observation(&mut savepoint).await?;
            sqlx::query("SELECT set_config('lock_timeout',$1,true),set_config('statement_timeout',$2,true)")
                .bind(previous_lock).bind(previous_statement).execute(&mut *savepoint).await?;
            Ok::<(), sqlx::Error>(())
        }
        .await;
        match outcome {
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
