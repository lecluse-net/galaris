//! Physical receipts outlive their conversation round. The owner locks the
//! round before retiring it and supplies only public Deep tool projections.
use super::{PgConnection, PgPool, Uuid, Value};

pub(crate) async fn conversation_calls(
    db: &mut PgConnection,
    round: Uuid,
    agent: i32,
) -> Result<Vec<Uuid>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT id FROM public.llm_calls
         WHERE conversation_round_id=$1 AND agent_id=$2 AND work_id IS NULL",
    )
    .bind(round)
    .bind(agent)
    .fetch_all(db)
    .await
}

/// Detach the entire history in one update. Only running calls may change
/// their terminal state, timing or failure evidence.
pub(crate) async fn retire_conversation_calls(
    db: &mut PgConnection,
    round: Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE public.llm_calls SET conversation_round_id=NULL,
            status=CASE WHEN status='running' THEN 'cancelled' ELSE status END,
            completed_at=CASE WHEN status='running' THEN statement_timestamp() ELSE completed_at END,
            duration=CASE WHEN status='running'
                THEN greatest(0,extract(epoch FROM statement_timestamp()-started_at)) ELSE duration END,
            error=CASE WHEN status='running'
                THEN coalesce(nullif(error,''),'LLM trace stopped because its conversation round was deleted.')
                ELSE error END
         WHERE conversation_round_id=$1",
    )
    .bind(round)
    .execute(db)
    .await?;
    Ok(())
}

pub(crate) async fn propose_deep_tools(
    pool: &PgPool,
    turn: Uuid,
    submission: Uuid,
    tools: Value,
) -> Result<bool, sqlx::Error> {
    let written = sqlx::query(
        "UPDATE public.llm_calls SET tool_calls=$3, updated_at=clock_timestamp()
         WHERE id=$1 AND deep_submission_id=$2 AND agent_run_id=$2
           AND purpose='conversation.deep' AND status='running'
           AND deleted_at IS NULL AND tool_calls='[]'::jsonb",
    )
    .bind(turn)
    .bind(submission)
    .bind(tools)
    .execute(pool)
    .await?;
    Ok(written.rows_affected() == 1)
}

/// Keep sibling calls and their order. A replay must never rewrite a settled tool.
pub(crate) async fn settle_deep_tools(
    db: &mut PgConnection,
    submission: Uuid,
    proposal: Value,
    status: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE public.llm_calls c SET tool_calls=(
           SELECT jsonb_agg(CASE WHEN tool @> $2::jsonb
               THEN jsonb_set(tool,'{status}',to_jsonb($3::text)) ELSE tool END ORDER BY pos)
           FROM jsonb_array_elements(c.tool_calls) WITH ORDINALITY AS batch(tool,pos)
         ), updated_at=clock_timestamp()
         WHERE c.deep_submission_id=$1 AND c.agent_run_id=$1 AND c.purpose='conversation.deep'
           AND c.status='completed' AND c.finish_reason='tool_use' AND c.deleted_at IS NULL
           AND c.tool_calls @> jsonb_build_array($2::jsonb)",
    )
    .bind(submission)
    .bind(proposal)
    .bind(status)
    .execute(db)
    .await?;
    Ok(())
}

pub(crate) async fn require_deep_tool(
    db: &mut PgConnection, submission: Uuid, expected: Value,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar("SELECT tool_calls @> $2::jsonb FROM public.llm_calls
        WHERE deep_submission_id=$1 AND agent_run_id=$1 AND purpose='conversation.deep'
        AND status='completed' AND finish_reason='tool_use' AND deleted_at IS NULL
        ORDER BY started_at DESC,id DESC LIMIT 1 FOR NO KEY UPDATE")
        .bind(submission).bind(expected).fetch_optional(db).await.map(|row| row.unwrap_or(false))
}
