//! Reserve the model request allowance of an authorized logical run.

use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::app::agent::contracts::InferenceOrigin;

const DEFAULT_REQUEST_LIMIT: u32 = 200;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LimitError {
    InvalidClaim,
    Exhausted,
    Storage,
}

/// Use the same transaction key and physical call lineage as the Python
/// gateway. The caller inserts the call before releasing this lock.
pub(crate) async fn enforce(
    transaction: &mut Transaction<'_, Postgres>,
    run_id: Uuid,
    agent_id: i32,
    origin: InferenceOrigin,
    purpose: &str,
    request_limit: Option<u32>,
) -> Result<(), LimitError> {
    let (task_id, round_id, deep_session_id) = match origin {
        InferenceOrigin::Task { task_id, .. }
            if matches!(
                purpose,
                "agent.exec" | "agent.dispatch" | "agent.planning" | "agent.synthesis"
            ) =>
        {
            (Some(task_id), None, None)
        }
        InferenceOrigin::Conversation { round_id }
            if run_id == round_id
                && matches!(purpose, "conversation.text" | "conversation.audio") =>
        {
            (None, Some(round_id), None)
        }
        InferenceOrigin::Conversation { round_id }
            if run_id == round_id
                && purpose == "conversation.task_objective"
                && request_limit == Some(3) =>
        {
            (None, Some(round_id), None)
        }
        InferenceOrigin::Deep {
            session_id,
            submission_id,
        } if run_id == submission_id && purpose == "conversation.deep" => {
            (None, None, Some(session_id))
        }
        _ => return Err(LimitError::InvalidClaim),
    };
    if agent_id <= 0 || request_limit == Some(0) {
        return Err(LimitError::InvalidClaim);
    }

    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(format!("app.llm.embedded:{run_id}"))
        .execute(&mut **transaction)
        .await
        .map_err(|_| LimitError::Storage)?;
    let limit = match request_limit {
        Some(limit) => limit,
        None => {
            let configured = sqlx::query_scalar::<_, Option<String>>(
                "SELECT value FROM public.params WHERE name = 'TASK_AGENT_MAX_REQUESTS'",
            )
            .fetch_optional(&mut **transaction)
            .await
            .map_err(|_| LimitError::Storage)?
            .flatten();
            configured
                .as_deref()
                .and_then(|value| value.trim().parse::<u32>().ok())
                .filter(|value| (1..=500).contains(value))
                .unwrap_or(DEFAULT_REQUEST_LIMIT)
        }
    };
    let count = sqlx::query_scalar::<_, i64>(
        "SELECT count(*) FROM public.llm_calls c
         WHERE c.agent_run_id = $1 AND c.agent_id = $2 AND c.purpose = $3
           AND c.task_id IS NOT DISTINCT FROM $4 AND c.deep_session_id IS NOT DISTINCT FROM $5
           AND ($6::uuid IS NULL OR c.conversation_round_id = $6)
           AND NOT ($6::uuid IS NOT NULL AND $3 = 'conversation.text' AND EXISTS (
                SELECT 1 FROM public.llm_call_events e WHERE e.call_id = c.id AND e.sequence = 1
                  AND e.payload->>'runtime' = 'rust'
                  AND e.payload#>>'{request,profile_fallback_from_call}' IS NOT NULL
           ))",
    )
    .bind(run_id)
    .bind(agent_id)
    .bind(purpose)
    .bind(task_id)
    .bind(deep_session_id)
    .bind(round_id)
    .fetch_one(&mut **transaction)
    .await
    .map_err(|_| LimitError::Storage)?;
    if count >= i64::from(limit) {
        Err(LimitError::Exhausted)
    } else {
        Ok(())
    }
}
