//! Persist the public operation fingerprint of an authorized Work console
//! callback. The signed gateway attempt owns the turn, never the raw tool
//! arguments or credentials used to compute that fingerprint.
use super::{InferenceError, PgConnection, PgPool, Uuid, Value};

pub(crate) async fn attest(
    pool: &PgPool,
    turn: Uuid,
    projection: Value,
) -> Result<(), InferenceError> {
    let written = sqlx::query(
        "UPDATE public.llm_calls SET tool_calls=$2,updated_at=clock_timestamp()
         WHERE id=$1 AND work_id IS NOT NULL AND work_attempt_id IS NOT NULL
           AND purpose='agent.exec' AND status='running' AND deleted_at IS NULL AND tool_calls='[]'::jsonb",
    )
    .bind(turn)
    .bind(projection)
    .execute(pool)
    .await
    .map_err(|_| InferenceError::Storage)?;
    (written.rows_affected() == 1)
        .then_some(())
        .ok_or(InferenceError::Forbidden)
}

pub(crate) async fn lock_inference(
    tx: &mut PgConnection,
    attempt: Uuid,
    work_attempt: Uuid,
    work: Uuid,
    lease: Uuid,
    run: Uuid,
) -> Result<Uuid, InferenceError> {
    sqlx::query_scalar(
        "SELECT i.id FROM public.llm_inference_attempts a
         JOIN public.llm_inferences i ON i.id=a.inference_id
         JOIN public.work_attempts w ON w.id=$2 AND w.work_id=$3 AND w.lease_token=$4
            AND w.data#>'{native_text,inference_id}'=to_jsonb(i.id)
         WHERE a.id=$1 AND i.generation=a.number AND i.status='running' AND a.status='running'
           AND a.lease_expires_at>clock_timestamp() AND i.authority->'manual_driver'='true'::jsonb
           AND i.request->'run_id'=to_jsonb($5::uuid) AND i.request->>'purpose'='agent.exec'
           AND i.request#>'{origin,attempt_id}'=to_jsonb(w.id)
           AND i.request#>'{origin,work_id}'=to_jsonb(w.work_id)
         FOR SHARE OF i,a",
    )
    .bind(attempt)
    .bind(work_attempt)
    .bind(work)
    .bind(lease)
    .bind(run)
    .fetch_optional(tx)
    .await
    .map_err(|_| InferenceError::Storage)?
    .ok_or(InferenceError::Forbidden)
}

/// A detached call has no worker lease of its own. Its immutable request
/// event must link this physical call to the current signed parent.
pub(crate) async fn lock_latest_call(
    tx: &mut PgConnection,
    work: Uuid,
    work_attempt: Uuid,
    run: Uuid,
    agent: i32,
    attempt: Uuid,
) -> Result<(Uuid, Value, bool), InferenceError> {
    sqlx::query_as(
        "SELECT c.id,c.tool_calls,coalesce(c.status='completed' AND c.finish_reason='tool_use',false)
         FROM public.llm_calls c JOIN public.llm_call_events e ON e.call_id=c.id AND e.sequence=1
         WHERE c.work_id=$1 AND c.work_attempt_id=$2 AND c.agent_run_id=$3 AND c.agent_id=$4
           AND c.purpose='agent.exec' AND c.deleted_at IS NULL AND c.inference_attempt_id IS NULL
           AND e.payload#>'{producer,parent,attempt_id}'=to_jsonb($5::uuid)
         ORDER BY c.started_at DESC,c.id DESC LIMIT 1 FOR NO KEY UPDATE OF c",
    )
    .bind(work)
    .bind(work_attempt)
    .bind(run)
    .bind(agent)
    .bind(attempt)
    .fetch_optional(tx)
    .await
    .map_err(|_| InferenceError::Storage)?
    .ok_or(InferenceError::Forbidden)
}

pub(crate) async fn complete(
    tx: &mut PgConnection,
    turn: Uuid,
    pending: Value,
    settled: Value,
) -> Result<(), InferenceError> {
    let written = sqlx::query(
        "UPDATE public.llm_calls SET tool_calls=$3,updated_at=clock_timestamp()
         WHERE id=$1 AND status='completed' AND deleted_at IS NULL AND tool_calls=$2",
    )
    .bind(turn)
    .bind(pending)
    .bind(settled)
    .execute(tx)
    .await
    .map_err(|_| InferenceError::Storage)?;
    (written.rows_affected() == 1)
        .then_some(())
        .ok_or(InferenceError::Forbidden)
}
