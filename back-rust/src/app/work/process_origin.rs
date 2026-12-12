use crate::core::authorize;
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
    if !authorize::lock_any(tx, user, role, rights).await? {
        return Ok(false);
    }
    let global = authorize::lock_any(tx, user, role, &["AGENT_MANAGE_ALL"]).await?;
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
    .bind(global)
    .bind(user)
    .bind(replay)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(row.is_some())
}
