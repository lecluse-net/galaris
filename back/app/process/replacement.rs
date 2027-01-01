//! An archived Process with uncertain remote effects still blocks a successor.
use crate::app::process::persistence::replacement as statements;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

pub async fn blocked(
    tx: &mut Transaction<'_, Postgres>,
    ids: &[Uuid],
    waiting: &[(Uuid, Uuid)],
) -> Result<bool, sqlx::Error> {
    let rows = sqlx::query_as::<_, (Uuid, Option<Uuid>, Option<Uuid>, bool)>(
        statements::BLOCKED_SELECT_RUNS,
    )
    .bind(ids)
    .fetch_all(&mut **tx)
    .await?;
    let mut unresolved: std::collections::HashSet<_> = waiting.iter().copied().collect();
    for (run, owner, waiter, blocked) in rows {
        if blocked {
            return Ok(true);
        }
        for id in owner.into_iter().chain(waiter) {
            unresolved.remove(&(id, run));
        }
    }
    Ok(!unresolved.is_empty())
}
