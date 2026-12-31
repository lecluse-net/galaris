use chrono::{DateTime, Utc};
use sqlx::PgPool;
use uuid::Uuid;

use super::cycles;
use crate::app::orchestration::work::release_goal_judgement_for_terminal_work;

/// Reconcile the exact Goal cycle of an already committed Work force stop.
///
/// The Work command owns authorization and commits its lease revocation first.
/// The resulting revision prevents a delayed follow-up from interpreting a
/// later execution of the same Work as the stop it was sent to reconcile.
pub(crate) async fn close_cycle_after_forced_work(
    pool: &PgPool,
    work_id: Uuid,
    expected_revision: i32,
    finished_at: DateTime<Utc>,
) -> Result<Option<Uuid>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let Some((cycle_id, goal_id)) = sqlx::query_as::<_, (Uuid, Uuid)>(
        "SELECT id, goal_id FROM public.goal_cycles
         WHERE work_id=$1 AND status <> 'DECIDED' AND verdict IS NULL",
    )
    .bind(work_id)
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(None);
    };

    // Keep the lock order shared by judgement and lifecycle edits: Goal,
    // cycle, Work. A busy Goal or cycle can be reconciled by a repeated stop.
    // Never make the emergency stop response wait for its owner.
    let Some(completed) = sqlx::query_scalar::<_, bool>(
        "SELECT status='COMPLETED' FROM public.goals
         WHERE id=$1 AND deleted_at IS NULL FOR NO KEY UPDATE SKIP LOCKED",
    )
    .bind(goal_id)
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(None);
    };
    let Some(relational) = sqlx::query_scalar::<_, bool>(
        "SELECT trigger_kind='RELATIONAL' FROM public.goal_cycles
         WHERE id=$1 AND goal_id=$2 AND work_id=$3 AND status <> 'DECIDED' AND verdict IS NULL
         FOR NO KEY UPDATE SKIP LOCKED",
    )
    .bind(cycle_id)
    .bind(goal_id)
    .bind(work_id)
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(None);
    };
    let Some(cost) =
        release_goal_judgement_for_terminal_work(&mut tx, work_id, Some(expected_revision)).await?
    else {
        return Ok(None);
    };

    let reason = if completed {
        "The Goal was already completed when its Work was force-terminated."
    } else {
        "The cycle was skipped because its Work was force-terminated by a user."
    };
    sqlx::query(
        "UPDATE public.goal_cycles
         SET status='DECIDED', verdict=CASE WHEN $2 THEN 'STOP'::goalverdict ELSE 'CONTINUE'::goalverdict END,
             reason=$3, progress_changed=false,
             progress_summary='No progress was inferred from the force-terminated Work.',
             evidence='[]'::jsonb, continuation_context=NULL, work_finished_at=$4, work_cost=$5,
             judge_finished_at=$4, error=NULL, lease_token=NULL, lease_owner=NULL, lease_expires_at=NULL,
             updated_at=clock_timestamp()
         WHERE id=$1",
    )
    .bind(cycle_id)
    .bind(completed)
    .bind(reason)
    .bind(finished_at)
    .bind(cost.max(0.0))
    .execute(&mut *tx)
    .await?;

    if !completed {
        // A relational completion has no delay to replan. A human pause keeps
        // its authority. An error is recoverable through the explicit stop.
        sqlx::query(
            "WITH next AS (
                SELECT id, CASE WHEN $2 THEN next_cycle_at
                                WHEN cycle_delay_seconds IS NOT NULL
                                THEN $3::timestamptz + GREATEST(0, cycle_delay_seconds) * interval '1 second'
                           END AS next_at
                FROM public.goals WHERE id=$1
            )
            UPDATE public.goals g
            SET status=CASE WHEN g.status='ERROR' THEN 'ACTIVE'::goalstatus ELSE g.status END,
                pause_reason=CASE WHEN g.status='ERROR' THEN NULL ELSE g.pause_reason END,
                completed_at=NULL, last_error=NULL, manual_run_requested_at=NULL,
                next_cycle_at=next.next_at, updated_at=clock_timestamp(), revision=g.revision+1
            FROM next WHERE g.id=next.id AND (
                g.status='ERROR' OR g.completed_at IS NOT NULL OR g.last_error IS NOT NULL
                OR g.manual_run_requested_at IS NOT NULL OR g.next_cycle_at IS DISTINCT FROM next.next_at
            )",
        )
        .bind(goal_id)
        .bind(relational)
        .bind(finished_at)
        .execute(&mut *tx)
        .await?;
    }

    cycles::enqueue_children(&mut tx, goal_id, cycle_id).await?;
    crate::app::memory::stage_goal_projections(&mut tx, &[goal_id]).await?;
    // PostgreSQL delivers this notice only if the cycle and its child
    // triggers commit together. A replay of a decided cycle emits nothing.
    crate::core::websocket::notify(
        &mut tx,
        "goal.update",
        None,
        serde_json::json!({"id":goal_id}),
    )
    .await?;
    tx.commit().await?;
    Ok(Some(goal_id))
}

#[cfg(test)]
#[path = "tests/forced_work/mod.rs"]
mod tests;
