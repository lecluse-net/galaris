use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::{FromRow, PgConnection, types::Json};
use uuid::Uuid;

#[derive(FromRow, Serialize)]
struct Cycle {
    id: Uuid,
    memory_item_id: Option<Uuid>,
    goal_id: Uuid,
    sequence: i32,
    trigger_kind: String,
    source_cycle_id: Option<Uuid>,
    work_id: Option<Uuid>,
    process_run_reference: Option<Uuid>,
    process_run_engine: Option<String>,
    process_finished_at: Option<DateTime<Utc>>,
    work_label: Option<String>,
    work_status: Option<String>,
    work_cost: f64,
    status: String,
    verdict: Option<String>,
    reason: Option<String>,
    progress_changed: Option<bool>,
    progress_summary: Option<String>,
    evidence: Json<Vec<String>>,
    work_finished_at: Option<DateTime<Utc>>,
    judge_cost: f64,
    judge_llm_id: Option<i32>,
    judge_attempt_count: i32,
    judge_started_at: Option<DateTime<Utc>>,
    judge_finished_at: Option<DateTime<Utc>>,
    error: Option<String>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

#[derive(Serialize)]
pub(super) struct CyclePage {
    items: Vec<Cycle>,
    total: i64,
    page: i64,
    page_size: i64,
}

pub(super) async fn enqueue_children(
    db: &mut PgConnection,
    goal: Uuid,
    cycle: Uuid,
) -> Result<(), sqlx::Error> {
    // Only the direct children receive this cycle. They enqueue their own
    // descendants when their respective cycles finish.
    sqlx::query(
        "INSERT INTO public.goal_cycle_triggers (id, goal_id, source_cycle_id)
         SELECT gen_random_uuid(), child.id, $2 FROM public.goals child
         WHERE child.parent_goal_id=$1 AND child.deleted_at IS NULL
         ON CONFLICT (goal_id, source_cycle_id) DO NOTHING",
    )
    .bind(goal)
    .bind(cycle)
    .execute(db)
    .await?;
    Ok(())
}

pub(super) async fn list(
    db: &mut PgConnection,
    goal: Uuid,
    user: i32,
    all_agents: bool,
    page: i64,
    page_size: i64,
    offset: i64,
) -> Result<Option<CyclePage>, sqlx::Error> {
    let visible: bool = sqlx::query_scalar(
        "SELECT EXISTS (
            SELECT 1 FROM public.goals g
            WHERE g.id = $1 AND g.deleted_at IS NULL
            AND ($3 OR (
                EXISTS (SELECT 1 FROM public.agents a
                        WHERE a.id = g.agent_id AND a.user_id = $2 AND a.deleted_at IS NULL)
                AND (g.referrer_agent_id IS NULL OR EXISTS (
                    SELECT 1 FROM public.agents r
                    WHERE r.id = g.referrer_agent_id AND r.user_id = $2 AND r.deleted_at IS NULL
                ))
            ))
        )",
    )
    .bind(goal)
    .bind(user)
    .bind(all_agents)
    .fetch_one(&mut *db)
    .await?;
    if !visible {
        return Ok(None);
    }

    let total: i64 =
        sqlx::query_scalar("SELECT count(*) FROM public.goal_cycles WHERE goal_id = $1")
            .bind(goal)
            .fetch_one(&mut *db)
            .await?;
    let items = sqlx::query_as(
        "SELECT c.id, c.memory_item_id, c.goal_id, c.sequence, c.trigger_kind::text,
                c.source_cycle_id, c.work_id, c.process_run_reference, c.process_run_engine,
                c.process_finished_at, w.label AS work_label, w.status::text AS work_status,
                CASE WHEN c.work_finished_at IS NULL THEN coalesce(w.cost, c.work_cost)
                     ELSE c.work_cost END AS work_cost,
                c.status::text, c.verdict::text, c.reason, c.progress_changed, c.progress_summary,
                c.evidence, c.work_finished_at, c.judge_cost, c.judge_llm_id, c.judge_attempt_count,
                c.judge_started_at, c.judge_finished_at, c.error, c.created_at, c.updated_at
         FROM public.goal_cycles c
         LEFT JOIN public.work w ON w.id = c.work_id AND w.deleted_at IS NULL
         WHERE c.goal_id = $1
         ORDER BY c.sequence DESC OFFSET $2 LIMIT $3",
    )
    .bind(goal)
    .bind(offset)
    .bind(page_size)
    .fetch_all(&mut *db)
    .await?;
    Ok(Some(CyclePage {
        items,
        total,
        page,
        page_size,
    }))
}
