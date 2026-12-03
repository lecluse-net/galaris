//! Commit-bound wakeup for the current Task projection.

use galaris_database::{Error, PgConnection, query};

pub(super) async fn notify_update(db: &mut PgConnection, task: &str) -> Result<(), Error> {
    query("SELECT pg_catalog.pg_notify($1, $2)")
        .bind(crate::archival::CHANNEL)
        .bind(format!("update:{task}"))
        .execute(db)
        .await?;
    Ok(())
}
