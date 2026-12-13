use super::*;
use crate::app::lab::{datasets::case_edit, from_source::call::markers, mcp::source_import::trace};
use futures_util::TryStreamExt;

#[cfg(test)]
mod tests;

#[derive(FromRow)]
struct Evidence {
    id: Uuid,
    work_id: Option<Uuid>,
    label: Option<String>,
    model: String,
    created_at: DateTime<Utc>,
    prompt: String,
    answer: Value,
}

pub(super) async fn read(
    db: &mut sqlx::PgConnection,
    mechanism: &str,
    owner: Option<i32>,
    pattern: &str,
    limit: i64,
) -> Result<Vec<Candidate>, ApiError> {
    // Match the source import scope in a single read-only snapshot. Fetch only
    // the evidence needed to validate a candidate, never the full call trace.
    let mut evidence = sqlx::query_as::<_, Evidence>(
        "SELECT c.id,c.work_id,w.label,c.created_at,c.prompt,
            coalesce(nullif(c.effective_model,''),c.requested_model) AS model,
            jsonb_build_object('response',c.response_text,'tools',c.tool_calls) AS answer
         FROM public.llm_calls c
         LEFT JOIN public.work w ON w.id=c.work_id AND w.deleted_at IS NULL
         WHERE c.deleted_at IS NULL AND c.status IN ('completed','success')
           AND c.system_prompt ILIKE ANY($1::text[])
           AND ($2::integer IS NULL OR EXISTS (
             SELECT FROM public.agents a WHERE a.deleted_at IS NULL AND a.user_id=$2
               AND (a.id=c.agent_id OR a.id=w.agent_id OR EXISTS (
                 SELECT FROM public.conversation_rounds cr
                 JOIN public.messenger_rooms r ON r.id=cr.room_id AND r.deleted_at IS NULL
                 JOIN public.connections conn ON conn.id=r.connection_id AND conn.active
                 WHERE cr.id=c.conversation_round_id AND conn.agent_id=a.id
               ) OR EXISTS (
                 SELECT FROM public.process_runs pr
                 WHERE pr.id=c.process_run_id AND pr.deleted_at IS NULL AND pr.launcher_agent_id=a.id
               ))
           ))
           AND ($3::text='%%' OR c.prompt ILIKE $3 OR c.requested_model ILIKE $3 OR c.effective_model ILIKE $3)
         ORDER BY c.created_at DESC,c.id DESC LIMIT $4",
    )
    .bind(markers(mechanism))
    .bind(owner)
    .bind(pattern)
    .bind((4 * limit).min(500))
    .fetch(db);
    let mut rows = Vec::new();
    while let Some(call) = evidence.try_next().await? {
        if !matches!(mechanism, "planner" | "goal_tracking")
            && trace::structured(&call.prompt).is_none()
        {
            continue;
        }
        let Some(output) = trace::output(&call.answer) else {
            continue;
        };
        if case_edit::validate_output(mechanism, output).is_err() {
            continue;
        }
        rows.push(Candidate {
            source_id: call.id,
            source_kind: "llm_call".into(),
            call_id: Some(call.id),
            work_id: call.work_id,
            label: call.label.unwrap_or_else(|| {
                format!("{mechanism} · {}", call.created_at.format("%Y-%m-%d %H:%M"))
            }),
            model: call.model,
            created_at: call.created_at,
            input_preview: input_preview(&call.prompt),
        });
        if rows.len() == limit as usize {
            break;
        }
    }
    Ok(rows)
}
