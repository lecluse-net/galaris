//! Close elapsed grants before projecting decisions into Chat. Work and
//! conversation supervisors own resumption and acknowledgement of wake_due_at.
use crate::app::services::providers::messenger::choices;
use sqlx::{Connection, PgConnection, PgPool};

pub(crate) async fn deny_pending(db: &mut PgConnection, connection: i32) -> Result<(), sqlx::Error> {
    let mut tx = db.begin().await?;
    let requests = sqlx::query_as::<_, (uuid::Uuid, String)>(
        "UPDATE public.service_action_authorizations
         SET status='denied', decision_source='connection_off', decided_at=statement_timestamp(),
             finished_at=statement_timestamp(), wake_due_at=statement_timestamp(),
             encrypted_arguments=NULL, notification_due_at=NULL
         WHERE connection_id=$1 AND status='pending' RETURNING id, context_key",
    )
    .bind(connection)
    .fetch_all(&mut *tx)
    .await?;
    for (id, context) in requests {
        choices::sync_authorizations(&mut tx, Some(id)).await?;
        // As with an explicit refusal, advance the waiting inference's
        // revision and publish its wake-up only when the transaction commits.
        crate::app::inference::store::approvals::decision_in(&mut tx, id, &context)
            .await.map_err(|error| sqlx::Error::Protocol(error.to_string()))?;
    }
    tx.commit().await
}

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
        super::notifications::changed(&mut tx).await?;
    }
    tx.commit().await?;
    let mut tx = pool.begin().await?;
    choices::sync_authorizations(&mut tx, None).await?;
    tx.commit().await
}
