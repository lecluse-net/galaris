//! The goal owner must own the protected tracking Document. Only export
//! the fields needed by its private Memory projection.
use serde_json::Value;
use sqlx::PgConnection;
use uuid::Uuid;

pub(crate) async fn detail(
    db: &mut PgConnection,
    id: Uuid,
) -> Result<Option<(i32, Option<Uuid>, bool, Value)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT g.agent_id,g.memory_item_id,g.deleted_at IS NOT NULL,
            jsonb_build_object('id',g.id,'title',g.title,'description',g.description,
              'tracking',d.content,'revision',g.revision,'status',g.status,
              'agent',jsonb_build_object('id',a.id,'first_name',a.first_name,'last_name',a.last_name),
              'referrer_type',g.referrer_type,'referrer_name',g.referrer_display_name,'platform',g.referrer_platform,
              'referrer',jsonb_build_object('id',g.referrer_agent_id,'first_name',r.first_name,'last_name',r.last_name),
              'delay',g.cycle_delay_seconds,'next_cycle_at',g.next_cycle_at,'completed_at',g.completed_at,
              'pause_reason',g.pause_reason,'last_error',g.last_error,'created_at',g.created_at,'updated_at',g.updated_at)
         FROM public.goals g
         JOIN public.agents a ON a.id=g.agent_id
         LEFT JOIN public.agents r ON r.id=g.referrer_agent_id AND r.deleted_at IS NULL
         LEFT JOIN public.documents d ON d.id=g.tracking_document_id AND d.owner_agent_id=g.agent_id
           AND d.deletion_protected AND d.deleted_at IS NULL AND d.content IS NOT NULL AND d.media_type='text/html'
         WHERE g.id=$1 AND (g.deleted_at IS NOT NULL OR a.deleted_at IS NULL)
         FOR UPDATE OF g FOR SHARE OF a"
    ).bind(id).fetch_optional(db).await
}

pub(crate) async fn attach(db: &mut PgConnection, id: Uuid, item: Option<Uuid>) -> Result<(), sqlx::Error> {
    // Derived references do not revise a Goal or invalidate its open editor.
    sqlx::query(
        "UPDATE public.goals SET memory_item_id=$2 WHERE id=$1 AND memory_item_id IS DISTINCT FROM $2",
    )
    .bind(id)
    .bind(item)
    .execute(db)
    .await?;
    Ok(())
}

pub(crate) async fn recent(db: &mut PgConnection, goal: Uuid) -> Result<Vec<Uuid>, sqlx::Error> {
    sqlx::query_scalar("SELECT id FROM public.goal_cycles WHERE goal_id=$1 ORDER BY sequence DESC,id DESC LIMIT 100 FOR UPDATE")
        .bind(goal).fetch_all(db).await
}

pub(crate) async fn outside(
    db: &mut PgConnection,
    goal: Uuid,
    keep: &[Uuid],
) -> Result<Vec<(Uuid, Uuid)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT id,memory_item_id FROM public.goal_cycles WHERE goal_id=$1 AND NOT(id=ANY($2))
         AND memory_item_id IS NOT NULL ORDER BY sequence,id LIMIT 100 FOR UPDATE",
    )
    .bind(goal)
    .bind(keep)
    .fetch_all(db)
    .await
}

/// Historical Work remains part of its cycle report, but another owner's
/// work or a different Goal cannot supply a result.
pub(crate) async fn cycle(
    db: &mut PgConnection,
    goal: Uuid,
    id: Uuid,
    owner: i32,
) -> Result<(Option<Uuid>, Value), sqlx::Error> {
    let (item, work, reference, mut body): (Option<Uuid>, Option<Uuid>, Option<Value>, Value) = sqlx::query_as(
        "SELECT c.memory_item_id,w.id,w.execution_result->'native_result',jsonb_build_object(
            'id',c.id,'sequence',c.sequence,'status',c.status,'verdict',c.verdict,
            'reason',c.reason,'progress_changed',c.progress_changed,'progress_summary',c.progress_summary,
            'evidence',c.evidence,'continuation_context',c.continuation_context,
            'work_finished_at',c.work_finished_at,'judge_finished_at',c.judge_finished_at,
            'work_cost',c.work_cost,'judge_cost',c.judge_cost,'error',c.error,
            'created_at',c.created_at,'updated_at',c.updated_at,
            'work_id',w.id,'label',w.label,'work_status',w.status,
            'result',w.execution_result->>'result','tools',w.execution_result->'tools_used')
         FROM public.goal_cycles c LEFT JOIN public.work w
           ON w.id=c.work_id AND w.agent_id=$3 AND (w.goal_id IS NULL OR w.goal_id=c.goal_id)
         WHERE c.goal_id=$1 AND c.id=$2",
    )
    .bind(goal)
    .bind(id)
    .bind(owner)
    .fetch_one(&mut *db)
    .await?;
    if let (Some(work), Some(reference)) = (work, reference) {
        let (answer, tools) =
            crate::app::work::result_content::answer_and_tools(db, work, &reference).await?;
        body["result"] = Value::String(answer);
        body["tools"] = tools;
    }
    Ok((item, body))
}
pub(crate) async fn attach_cycle(
    db: &mut PgConnection,
    goal: Uuid,
    id: Uuid,
    item: Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE public.goal_cycles SET memory_item_id=$3 WHERE goal_id=$1 AND id=$2 AND memory_item_id IS DISTINCT FROM $3")
        .bind(goal).bind(id).bind(item).execute(db).await?;
    Ok(())
}
