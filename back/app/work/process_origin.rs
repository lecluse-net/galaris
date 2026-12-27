use sqlx::{Postgres, Transaction};
use uuid::Uuid;

/// Authorize a Process attachment under the same role as the launch.
/// A read-only replay may return a receipt after the Work has ended.
/// Creating a wait or dispatching a job always requires a live origin.
pub(crate) async fn lock_process_origin(
    tx: &mut Transaction<'_, Postgres>,
    user: i32,
    role: Option<i32>,
    work: Uuid,
    agent: i32,
    replay: bool,
) -> Result<bool, sqlx::Error> {
    let rights: &[&str] = if replay {
        &["WORK_ACCESS", "WORK_EDIT"]
    } else {
        &["WORK_EDIT"]
    };
    let Some(scope) = super::native_read::Scope::lock(tx, user, role, rights).await? else {
        return Ok(false);
    };
    // A parent suspended solely for collaboration must be able to start
    // the very process it awaits. A synthetic wait cannot itself launch.
    let row = sqlx::query(
        r#"SELECT w.id FROM public.work w
           JOIN public.agents a ON a.id=w.agent_id AND a.deleted_at IS NULL
           WHERE w.id=$1 AND w.agent_id=$2 AND w.deleted_at IS NULL
             AND ($3 OR a.user_id=$4)
             AND ($5 OR (
                w.status IN ('CREATE','DISPATCH','EXEC','PLAN') AND NOT w.cancel_requested
                AND jsonb_typeof(w.data->'awaiting_reply') IS DISTINCT FROM 'object'
                AND ((NOT w.paused AND coalesce(w.data->'pause_reasons','[]')='[]'::jsonb)
                     OR (w.paused AND w.data->'pause_reasons' ?| ARRAY['await','child']
                         AND w.data->'pause_reasons' <@ '["await","child"]'::jsonb))
             ))
           FOR NO KEY UPDATE OF w FOR SHARE OF a"#,
    )
    .bind(work)
    .bind(agent)
    .bind(scope.global)
    .bind(user)
    .bind(replay)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(row.is_some())
}

/// A Process wait is a coordination record owned by a Work, not another
/// leaf in its frozen plan. Keep an active lease alive while it runs, and
/// wait for any outstanding contribution before advancing the parked plan.
pub(super) async fn plan_waiting(
    tx: &mut Transaction<'_, Postgres>,
    root: Uuid,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM public.work w
            JOIN public.work c ON c.parent_id=w.id AND c.source_work_id=w.id
            WHERE (w.id=$1 OR (w.parent_id=$1 AND w.data ? 'plan_step'))
              AND NOT c.ai AND c.deleted_at IS NULL AND NOT c.data ? 'plan_step'
              AND c.data#>>'{awaiting_reply,kind}'='process'
              AND c.status NOT IN ('SUCCESS','ERROR'))",
    )
    .bind(root)
    .fetch_one(&mut **tx)
    .await
}
