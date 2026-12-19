//! Close elapsed grants before projecting decisions into Chat. Work and
//! conversation supervisors own resumption and acknowledgement of wake_due_at.
use crate::app::messenger::choices;
use sqlx::PgPool;

pub(crate) async fn tick(pool: &PgPool) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    let elapsed = sqlx::query(
        "WITH elapsed AS (
        SELECT id FROM public.service_action_authorizations
        WHERE status IN ('pending','approved') AND expires_at <= statement_timestamp()
        ORDER BY expires_at,id LIMIT 200 FOR UPDATE SKIP LOCKED
    )
    UPDATE public.service_action_authorizations a
       SET status='expired',encrypted_arguments=NULL,notification_due_at=NULL,
           finished_at=statement_timestamp(),wake_due_at=statement_timestamp()
      FROM elapsed WHERE a.id=elapsed.id",
    )
    .execute(&mut *tx)
    .await?;
    if elapsed.rows_affected() > 0 {
        crate::core::websocket::notify(&mut tx, "approval.wake", None, serde_json::Value::Null).await?;
    }
    tx.commit().await?;
    let mut tx = pool.begin().await?;
    choices::sync_authorizations(&mut tx, None).await?;
    tx.commit().await
}
