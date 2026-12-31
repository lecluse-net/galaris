//! Read the settled Work outcome for the exact native Goal cycle that owns it.

use chrono::{DateTime, Utc};
use sqlx::{FromRow, PgConnection};
use uuid::Uuid;

use super::{native_text::WORKER, scheduled_admission::goal_receipt};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum TerminalStatus {
    Success,
    Error,
    Cancelled,
}

#[derive(Debug, PartialEq)]
pub(crate) struct TerminalOutcome {
    pub(crate) attempt_id: Uuid,
    pub(crate) agent_id: i32,
    pub(crate) requester_user_id: Option<i32>,
    pub(crate) revision: i32,
    pub(crate) finished_at: DateTime<Utc>,
    pub(crate) cost: f64,
    pub(crate) status: TerminalStatus,
    /// Recorded Work observation, not an instruction or authorization.
    pub(crate) context: Option<String>,
}

#[derive(FromRow)]
struct SettledWork {
    result_ref: Option<serde_json::Value>,
    attempt_id: Uuid,
    agent_id: i32,
    requester_user_id: Option<i32>,
    revision: i32,
    finished_at: Option<DateTime<Utc>>,
    cost: f64,
    status: String,
    context: Option<String>,
}

/// Goal calls this after locking the Goal and its exact cycle. A read neither
/// consumes the outcome nor releases retention. The latter is part of Goal's
/// eventual verdict transaction, never of the preceding Work settlement.
pub(crate) async fn load_terminal(
    db: &mut PgConnection,
    goal_id: Uuid,
    cycle_id: Uuid,
    work_id: Uuid,
) -> Result<Option<TerminalOutcome>, sqlx::Error> {
    let mut row: Option<SettledWork> = sqlx::query_as(
        r#"SELECT a.id AS attempt_id,w.agent_id,w.requester_user_id,w.revision,w.cost,
              CASE WHEN w.status='ERROR' AND a.status='SUCCESS' THEN
                  CASE WHEN pg_input_is_valid(handoff.data->>'finished_at','timestamp with time zone')
                       THEN (handoff.data->>'finished_at')::timestamptz END
                   ELSE a.finished_at END AS finished_at,
              CASE WHEN w.status='SUCCESS' THEN 'success'
                   WHEN a.status='CANCELLED' OR handoff.data->>'status'='cancelled' THEN 'cancelled'
                   ELSE 'error' END AS status,
              w.execution_result->'native_result' AS result_ref,
              CASE WHEN jsonb_typeof(w.execution_result->'result')='string'
                   THEN w.execution_result->>'result' ELSE coalesce(w.feedback,w.last_error) END AS context
         FROM public.work w
         JOIN public.work_attempts a ON a.work_id=w.id AND a.attempt_number=w.attempt_count
         CROSS JOIN LATERAL (SELECT CASE WHEN w.status='ERROR' AND a.status='SUCCESS'
            THEN w.data->'native_goal_terminal_after_dispatch' END AS data) handoff
         WHERE w.id=$1 AND w.goal_id=$2 AND w.data->'goal_cycle_id'=to_jsonb($3::uuid)
           AND w.data->'native_goal_admission'=$4 AND w.ai AND w.parent_id IS NULL AND w.source_work_id IS NULL
           AND w.agent_id IS NOT NULL
           AND w.deleted_at IS NULL AND NOT w.cancel_requested
           AND w.lease_token IS NULL AND w.lease_expires_at IS NULL
           AND a.worker_id=$5 AND a.finished_at IS NOT NULL AND NOT a.retryable
           AND a.data->'force_terminated' IS DISTINCT FROM 'true'::jsonb
           AND a.data#>'{native_text,claim,work_id}'=to_jsonb(w.id)
           AND a.data#>'{native_text,claim,attempt_id}'=to_jsonb(a.id)
           AND ((w.status='SUCCESS' AND a.phase='DISPATCH' AND a.status='SUCCESS'
                 AND w.execution_result->'success'='true'::jsonb
                 AND a.data #> ARRAY['agent_inference_receipts',a.data#>>'{native_text,inference_id}']
                     =jsonb_build_object('run_id',a.data#>'{native_text,claim,run_id}','status','completed'))
             OR (w.status='ERROR' AND a.phase IN ('CREATE','DISPATCH') AND a.status IN ('ERROR','CANCELLED'))
             OR (w.status='ERROR' AND (a.phase='CREATE' OR (a.phase='DISPATCH' AND a.data ? 'native_input' AND a.data#>>'{native_tools,effects,-1,tool_name}'='goal_ask_referrer')) AND a.status='SUCCESS'
                 AND handoff.data->'attempt_id'=to_jsonb(a.id)
                 AND handoff.data->>'status' IN ('cancelled','error')))
           AND NOT EXISTS (SELECT FROM public.work_attempts later WHERE later.work_id=w.id
                            AND (later.attempt_number>a.attempt_number OR later.status='CLAIMED'))
         FOR NO KEY UPDATE OF w"#,
    )
    .bind(work_id)
    .bind(goal_id)
    .bind(cycle_id)
    .bind(goal_receipt(goal_id, cycle_id))
    .bind(WORKER)
    .fetch_optional(&mut *db)
    .await?;
    if let Some(terminal) = &mut row
        && let Some(reference) = &terminal.result_ref
    {
        terminal.context = Some(super::result_content::answer(db, work_id, reference).await?);
    }
    Ok(row.and_then(|row| {
        let status = match row.status.as_str() {
            "success" => TerminalStatus::Success,
            "error" => TerminalStatus::Error,
            "cancelled" => TerminalStatus::Cancelled,
            _ => return None,
        };
        (row.cost.is_finite() && row.cost >= 0.0).then_some(())?;
        Some(TerminalOutcome {
            attempt_id: row.attempt_id,
            agent_id: row.agent_id,
            requester_user_id: row.requester_user_id,
            revision: row.revision,
            finished_at: row.finished_at?,
            cost: row.cost,
            status,
            context: row.context,
        })
    }))
}
