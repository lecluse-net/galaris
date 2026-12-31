//! Reconstruct execution details only after Work has established visibility.
use serde_json::Value;
use sqlx::{PgConnection, QueryBuilder};
use uuid::Uuid;

mod activity;
pub(super) use activity::activity;
pub(crate) use activity::inspect_workflow_work_items;
pub(super) use crate::app::work::native_read::*;

pub(super) async fn by_id(
    db: &mut PgConnection,
    scope: Scope,
    id: Uuid,
) -> Result<Option<Value>, sqlx::Error> {
    let mut query = QueryBuilder::new("SELECT to_jsonb(visible) FROM (SELECT ");
    query.push(PROJECTION);
    query.push(", (SELECT t.data#>'{native_tools,effects}' FROM public.work_attempts t
        WHERE t.work_id=w.id AND t.attempt_number=w.attempt_count AND t.worker_id=")
        .push_bind(super::native_text::WORKER)
        .push(" AND w.status IN ('SUCCESS','ERROR') AND t.status=w.status::text
          AND t.finished_at IS NOT NULL AND t.data#>>'{agent_run,driver_code}' IN ('internal','claude_embedded')
          AND t.data#>'{agent_run,attempt_id}'=to_jsonb(t.id)) AS _effects");
    scope.visible(&mut query);
    query.push(" AND w.id=").push_bind(id).push(") visible");
    let Some(mut work) = query.build_query_scalar::<Value>().fetch_optional(&mut *db).await? else {
        return Ok(None);
    };
    super::result_content::hydrate_work(db, id, &mut work).await?;
    let effects = work.as_object_mut().and_then(|row| row.remove("_effects"));
    if let Some(effects) = effects.as_ref().and_then(Value::as_array)
        && let Some(messages) = work.get_mut("execution_result")
            .and_then(|result| result.get_mut("messages")).and_then(Value::as_array_mut)
        && !messages.iter().any(|message| message["type"] == "tool")
    {
        messages.splice(..0, activity::native_tool_messages(effects));
    }
    Ok(Some(public(work)))
}

/// Hydrate only the source execution. Lab applies its own redaction before
/// making a trace independently readable. No checkpoint is exported.
pub(crate) async fn lock_execution_evidence(
    db: &mut PgConnection,
    id: Uuid,
    manager: Option<i32>,
) -> Result<Option<Value>, sqlx::Error> {
    let Some(mut row) = sqlx::query_scalar::<_, Value>(
        "SELECT jsonb_build_object('label',w.label,'revision',w.revision,'objective',w.objective,
            'status',w.status,'language',w.data->>'language','driver',coalesce(a.agent_driver,''),
            'execution_result',w.execution_result,'agent',jsonb_build_object('first_name',a.first_name,
            'last_name',a.last_name,'code',a.code,'job_title',a.job_title,'personality',a.personality,
            'job_description',a.job_description))
         FROM public.work w LEFT JOIN LATERAL (
            SELECT user_id,agent_driver,first_name,last_name,code,job_title,personality,job_description
            FROM public.agents WHERE id=w.agent_id AND deleted_at IS NULL FOR SHARE
         ) a ON true
         WHERE w.id=$1 AND w.deleted_at IS NULL AND ($2::integer IS NULL OR a.user_id=$2)
         FOR SHARE OF w",
    )
    .bind(id)
    .bind(manager)
    .fetch_optional(&mut *db)
    .await? else {
        return Ok(None);
    };
    crate::app::orchestration::work::result_content::hydrate(db, id, &mut row["execution_result"]).await?;
    Ok(Some(row))
}

#[derive(sqlx::FromRow)]
pub(crate) struct MemoryCapture {
    pub(crate) agent_id: i32,
    pub(crate) label: String,
    pub(crate) objective: String,
    pub(crate) answer: String,
    pub(crate) result_ref: Option<Value>,
    pub(crate) tools_used: Value,
    pub(crate) message_platform: Option<String>,
    pub(crate) message_group_id: Option<String>,
    pub(crate) contact_memory_item_id: Option<Uuid>,
    pub(crate) data: Value,
}

pub(crate) async fn memory_capture(
    db: &mut PgConnection,
    work: Uuid,
) -> Result<Option<MemoryCapture>, sqlx::Error> {
    let mut row = sqlx::query_as::<_, MemoryCapture>(
        "SELECT w.agent_id,COALESCE(w.label,'') AS label,COALESCE(w.objective,'') AS objective,
                COALESCE(w.execution_result->>'result','') AS answer,
                w.execution_result->'native_result' AS result_ref,
                COALESCE(w.execution_result->'tools_used','[]'::jsonb) AS tools_used,
                w.message_platform,w.message_group_id,w.contact_memory_item_id,COALESCE(w.data,'{}'::jsonb) AS data
         FROM public.work w JOIN public.agents a ON a.id=w.agent_id AND a.deleted_at IS NULL
         WHERE w.id=$1 AND w.status='SUCCESS' AND w.deleted_at IS NULL
           AND w.parent_id IS NULL AND w.goal_id IS NULL
           AND w.execution_result->'success'='true'::jsonb
           AND COALESCE(w.execution_result->>'disposition','completed')='completed'
           AND COALESCE(jsonb_typeof(w.execution_result->'result'),'string')='string'
         FOR SHARE OF w,a",
    )
    .bind(work)
    .fetch_optional(&mut *db)
    .await?;
    if let Some(terminal) = &mut row
        && let Some(reference) = &terminal.result_ref
    {
        (terminal.answer, terminal.tools_used) =
            crate::app::orchestration::work::result_content::answer_and_tools(db, work, reference).await?;
    }
    Ok(row)
}
