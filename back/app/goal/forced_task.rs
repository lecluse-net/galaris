//! Close Goal cycles whose Task was stopped by its operator.

use galaris_database::{Error, PgConnection, Row, query};

#[derive(Debug)]
pub struct ClosedCycle {
    pub goal: String,
    pub cycle: String,
}

/// Called inside the Task archive transaction, after terminalization. Ordinary
/// judgement locks Goal → cycle → Task and can be waiting on one of our Tasks.
/// Never wait for its opposing lock. PG aborts on contention and the request
/// can retry without publishing a partial archive or a duplicate trigger.
pub async fn close_for_archived_tasks(
    db: &mut PgConnection,
    tasks: &[String],
    actor: i32,
) -> Result<Vec<ClosedCycle>, Error> {
    close(db, tasks, actor, None).await
}

/// A force-terminated Task remains visible. Its operator stop has already
/// committed, so the cycle records that stop instant, not observer latency.
pub async fn close_after_forced_task(
    db: &mut PgConnection,
    task: &str,
    actor: i32,
    finished_at: &str,
) -> Result<Vec<ClosedCycle>, Error> {
    close(db, &[task.to_owned()], actor, Some(finished_at)).await
}

async fn close(
    db: &mut PgConnection,
    tasks: &[String],
    actor: i32,
    stopped_at: Option<&str>,
) -> Result<Vec<ClosedCycle>, Error> {
    if tasks.is_empty() {
        return Ok(Vec::new());
    }
    query(
        "SELECT goal.id FROM public.goals goal
           WHERE goal.deleted_at IS NULL AND EXISTS (
               SELECT 1 FROM public.goal_cycles cycle WHERE cycle.goal_id=goal.id
                 AND cycle.task_id=ANY($1::text[]::uuid[])
                 AND cycle.verdict IS NULL AND cycle.status<>'DECIDED'
           ) ORDER BY goal.id FOR UPDATE NOWAIT",
    )
    .bind(tasks)
    .fetch_all(&mut *db)
    .await?;
    let rows = query(
        "SELECT goal.id::text AS goal, goal.status='COMPLETED' AS completed,
                cycle.id::text AS cycle, cycle.trigger_kind='RELATIONAL' AS relational,
                greatest(0.0, task.cost) AS task_cost
           FROM public.goal_cycles cycle JOIN public.goals goal ON goal.id=cycle.goal_id
           JOIN public.tasks task ON task.id=cycle.task_id
           WHERE task.id=ANY($1::text[]::uuid[]) AND task.status IN ('SUCCESS','ERROR')
             AND task.lease_token IS NULL AND task.deleted_at IS NULL AND goal.deleted_at IS NULL
             AND cycle.verdict IS NULL AND cycle.status<>'DECIDED'
           ORDER BY goal.id, cycle.sequence FOR UPDATE OF cycle NOWAIT",
    )
    .bind(tasks)
    .fetch_all(&mut *db)
    .await?;
    let mut result = Vec::with_capacity(rows.len());
    for row in rows {
        let goal: String = row.try_get("goal")?;
        let cycle: String = row.try_get("cycle")?;
        let complete: bool = row.try_get("completed")?;
        query(
            "UPDATE public.goal_cycles SET status='DECIDED', verdict=$2::text::public.goalverdict,
                    reason=$3, progress_changed=false,
                    progress_summary='No progress was inferred from the force-terminated Task.',
                    evidence='[]'::jsonb, continuation_context=NULL,
                    task_finished_at=coalesce($5::text::timestamptz,transaction_timestamp()), task_cost=$4,
                    judge_finished_at=coalesce($5::text::timestamptz,transaction_timestamp()), error=NULL, updated_at=transaction_timestamp(),
                    lease_token=NULL, lease_owner=NULL, lease_expires_at=NULL
              WHERE id=$1::text::uuid",
        ).bind(&cycle)
        .bind(if complete { "STOP" } else { "CONTINUE" })
        .bind(if complete { "The Goal was already completed when its Task was force-terminated." }
              else { "The cycle was skipped because its Task was force-terminated by a user." })
        .bind(row.try_get::<f64, _>("task_cost")?)
        .bind(stopped_at)
        .execute(&mut *db).await?;
        if !complete {
            query(
                "WITH change AS (SELECT id, CASE WHEN $3 THEN next_cycle_at
                         ELSE coalesce($4::text::timestamptz,transaction_timestamp())
                              + make_interval(secs => cycle_delay_seconds) END AS next
                    FROM public.goals WHERE id=$1::text::uuid)
                 UPDATE public.goals AS goal SET
                    status=CASE WHEN goal.status='ERROR' THEN 'ACTIVE'::public.goalstatus ELSE goal.status END,
                    pause_reason=CASE WHEN goal.status='ERROR' THEN NULL ELSE goal.pause_reason END,
                    completed_at=NULL, last_error=NULL, manual_run_requested_at=NULL,
                    next_cycle_at=change.next, revision=goal.revision+1,
                    updated_at=transaction_timestamp(), updated_by=$2
                 FROM change WHERE change.id=goal.id
                   AND (goal.status='ERROR' OR goal.completed_at IS NOT NULL OR goal.last_error IS NOT NULL
                        OR goal.manual_run_requested_at IS NOT NULL OR goal.next_cycle_at IS DISTINCT FROM change.next)",
            ).bind(&goal).bind(actor).bind(row.try_get::<bool, _>("relational")?).bind(stopped_at)
            .execute(&mut *db).await?;
        }
        query(
            "INSERT INTO public.goal_cycle_triggers (id, goal_id, source_cycle_id)
             SELECT pg_catalog.gen_random_uuid(), child.id, $2::text::uuid
               FROM public.goals child WHERE child.parent_goal_id=$1::text::uuid AND child.deleted_at IS NULL
             ON CONFLICT (goal_id,source_cycle_id) DO NOTHING",
        ).bind(&goal).bind(&cycle).execute(&mut *db).await?;
        result.push(ClosedCycle { goal, cycle });
    }
    Ok(result)
}
