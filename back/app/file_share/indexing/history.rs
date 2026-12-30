//! Keep the current root's scan marker when periodic rescanning is disabled.
//! Indexed passages are shared by content, so only prune them after retiring
//! stale source pointers in the same transaction.
use sqlx::{PgConnection, PgPool};

#[cfg(test)]
#[path = "../tests/indexing/history/mod.rs"]
mod tests;

pub(super) async fn tick(pool: &PgPool) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    prune(&mut tx).await?;
    tx.commit().await
}

async fn prune(db: &mut PgConnection) -> Result<(), sqlx::Error> {
    sqlx::query(
        "DELETE FROM public.file_observation_repairs
        WHERE status<>'pending' AND started_at<transaction_timestamp()-interval '720 hours'",
    )
    .execute(&mut *db)
    .await?;
    sqlx::query(include_str!("history/retire.sql"))
        .execute(&mut *db)
        .await?;
    sqlx::query(
        "WITH orphans AS (
        SELECT c.id FROM public.resource_index_contents c
        WHERE NOT EXISTS (SELECT FROM public.resource_index_sources s WHERE s.content_id=c.id)
        ORDER BY c.id LIMIT 500 FOR UPDATE OF c SKIP LOCKED
    )
    DELETE FROM public.resource_index_contents c USING orphans o WHERE c.id=o.id
        AND NOT EXISTS (SELECT FROM public.resource_index_sources s WHERE s.content_id=c.id)",
    )
    .execute(&mut *db)
    .await?;
    Ok(())
}
