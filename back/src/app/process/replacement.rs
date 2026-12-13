//! An archived Process with uncertain remote effects still blocks a successor.
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

pub(crate) async fn blocked(
    tx: &mut Transaction<'_, Postgres>,
    ids: &[Uuid],
    waiting: &[(Uuid, Uuid)],
) -> Result<bool, sqlx::Error> {
    let rows = sqlx::query_as::<_, (Uuid, Option<Uuid>, Option<Uuid>, bool)>(
        "SELECT id,work_id,await_work_id,status NOT IN ('success','error','cancelled')
             OR engine_metadata->'remote_may_continue' IS NOT DISTINCT FROM 'true'::jsonb
         FROM public.process_runs
         WHERE work_id=ANY($1) OR await_work_id=ANY($1)
         ORDER BY id FOR SHARE",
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
