//! Memory selects the capture policy. Work pins the exact requester,
//! visibility and terminal receipt before returning any private context.
use serde_json::Value;
use sqlx::PgConnection;
use uuid::Uuid;

pub(crate) async fn memory_scope(
    db: &mut PgConnection,
    agent: i32,
    work: Uuid,
) -> Result<Option<(Option<Uuid>, Option<Uuid>)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT contact_memory_item_id,topic_id FROM public.work
         WHERE id=$1 AND agent_id=$2 AND deleted_at IS NULL FOR SHARE",
    )
    .bind(work)
    .bind(agent)
    .fetch_optional(db)
    .await
}

/// File search and read exclude delegation. Existing contact resolution
/// checks only the human requester and does not grant file access.
pub(crate) async fn file_memory_scope(
    db: &mut PgConnection,
    agent: i32,
    work: Uuid,
    user: i32,
    strict: bool,
) -> Result<Option<(Option<Uuid>, Option<Uuid>)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT contact_memory_item_id,topic_id FROM public.work
         WHERE id=$1 AND agent_id=$2 AND (requester_user_id=$3 OR
             (requester_user_id IS NULL AND contact_memory_item_id IS NULL))
           AND (NOT $4 OR requester_agent_id IS NULL OR requester_agent_id=$2)
           AND deleted_at IS NULL FOR SHARE",
    )
    .bind(work)
    .bind(agent)
    .bind(user)
    .bind(strict)
    .fetch_optional(db)
    .await
}

/// Independent requester check for consumers that need no contact details.
pub(crate) async fn file_memory_allowed(
    db: &mut PgConnection,
    agent: i32,
    work: Uuid,
    user: i32,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM public.work WHERE id=$1 AND agent_id=$2 AND deleted_at IS NULL
          AND (requester_user_id IS NULL OR requester_user_id=$3)
          AND (requester_agent_id IS NULL OR requester_agent_id=$2) FOR SHARE)",
    )
    .bind(work)
    .bind(agent)
    .bind(user)
    .fetch_one(db)
    .await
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
            crate::app::work::result_content::answer_and_tools(db, work, reference).await?;
    }
    Ok(row)
}
