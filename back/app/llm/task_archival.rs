//! Close retained physical call traces in a terminal Task archive transaction.

use galaris_database::{Error, PgConnection, query};

/// This stages only currently running, non-historized traces whose Tasks the
/// caller has already locked. Never lose cost, token data or partial outputs.
/// A competing trace writer is an error so the caller can roll back the
/// entire archive instead of relying on an eventual Python reconciler.
pub async fn cancel_task_traces(
    connection: &mut PgConnection,
    task_ids: &[String],
    user_id: i32,
) -> Result<(), Error> {
    query(
        "WITH closing AS MATERIALIZED (
            SELECT id FROM public.llm_calls
            WHERE task_id = ANY($1::text[]::uuid[]) AND deleted_at IS NULL AND status = 'running'
            ORDER BY id FOR UPDATE NOWAIT
        ), tick AS (SELECT clock_timestamp() AS ts)
        UPDATE public.llm_calls AS call
        SET status = 'cancelled',
            completed_at = tick.ts,
            duration = greatest(0, extract(epoch FROM tick.ts - call.started_at)),
            error = coalesce(nullif(call.error, ''), 'LLM trace stopped because its Task was deleted.'),
            updated_at = tick.ts,
            updated_by = $2
        FROM closing, tick WHERE call.id = closing.id",
    )
    .bind(task_ids)
    .bind(user_id)
    .execute(connection)
    .await?;
    Ok(())
}
