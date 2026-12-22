use serde_json::{Value, json};
use sqlx::{FromRow, PgConnection, Postgres, Transaction};
use uuid::Uuid;

use super::{CallAdmission, Lease, Operation, StoreError, admit_owned_call};

#[derive(FromRow)]
pub(super) struct PhysicalCalls {
    pub total: i64,
    pub output_retries: i64,
    pub codex_retries: i64,
}

pub(super) async fn physical_calls(
    connection: &mut PgConnection,
    lease: &Lease,
) -> Result<PhysicalCalls, StoreError> {
    Ok(sqlx::query_as(
        "SELECT count(*) AS total,
            count(*) FILTER (WHERE e.payload#>'{request,output_retry_of}' IS NOT NULL) AS output_retries,
            count(*) FILTER (WHERE e.payload#>'{request,codex_retry_of}' IS NOT NULL) AS codex_retries
         FROM llm_calls c LEFT JOIN llm_call_events e ON e.call_id=c.id AND e.sequence=1
         WHERE c.inference_attempt_id=$1",
    )
    .bind(lease.attempt_id)
    .fetch_one(connection)
    .await?)
}

#[derive(FromRow)]
pub(super) struct RetryPredecessor {
    request: Value,
    fallback_profile_id: Option<i32>,
    fallback_from_llm_id: Option<i32>,
    fallback_reason: Option<String>,
}

/// Reuse the effective call scope and sanitized request of the latest failure.
pub(super) async fn retry_predecessor(
    connection: &mut PgConnection,
    lease: &Lease,
    rejected_call: Uuid,
    finish_reason: &str,
    admission: &CallAdmission<'_>,
) -> Result<RetryPredecessor, StoreError> {
    sqlx::query_as(
        "SELECT e.payload->'request' AS request,
            c.fallback_profile_id,c.fallback_from_llm_id,c.fallback_reason
         FROM llm_calls c JOIN llm_call_events e ON e.call_id=c.id AND e.sequence=1
         WHERE c.id=$1 AND c.inference_attempt_id=$2 AND c.status=CASE WHEN $3='manual_call_recovery' THEN 'cancelled' WHEN $3='tool_calls' THEN 'completed' ELSE 'failed' END
           AND c.finish_reason=$3 AND c.llm_id=$4 AND c.requested_model=$5
           AND c.agent_run_id=$6 AND c.purpose=$7 AND c.agent_id IS NOT DISTINCT FROM $8
           AND c.work_id IS NOT DISTINCT FROM $9 AND c.work_attempt_id IS NOT DISTINCT FROM $10
           AND c.conversation_round_id IS NOT DISTINCT FROM $11
           AND c.deep_session_id IS NOT DISTINCT FROM $12
           AND c.deep_submission_id IS NOT DISTINCT FROM $13
           AND e.payload->'provider_id'=to_jsonb($14::integer)
           AND c.provider_code IS NOT DISTINCT FROM $15
           AND e.payload->>'runtime'='rust'
           AND EXISTS (
               SELECT 1 FROM llm_call_events r WHERE r.call_id=c.id AND (r.sequence=2 OR $3 IN ('manual_call_recovery','tool_calls'))
               AND r.payload->>'kind'='result' AND (CASE WHEN $3='tool_calls' THEN r.payload#>>'{result,metadata,finish_reason}'
                    ELSE r.payload#>>'{result,metadata,retry_kind}' END)=$3
           )
           AND NOT EXISTS (
               SELECT 1 FROM llm_calls later
               JOIN llm_call_events next ON next.call_id=later.id AND next.sequence=1
               WHERE later.inference_attempt_id=$2 AND next.inference_sequence>e.inference_sequence
           )",
    )
    .bind(rejected_call)
    .bind(lease.attempt_id)
    .bind(finish_reason)
    .bind(admission.llm_id)
    .bind(admission.model)
    .bind(admission.run_id)
    .bind(admission.purpose)
    .bind(admission.agent_id)
    .bind(admission.work_id)
    .bind(admission.work_attempt_id)
    .bind(admission.conversation_round_id)
    .bind(admission.deep_session_id)
    .bind(admission.deep_submission_id)
    .bind(admission.provider_id)
    .bind(admission.provider_code)
    .fetch_optional(connection)
    .await?
    .ok_or(StoreError::Conflict(
        "The call does not follow the eligible rejection",
    ))
}

pub(super) async fn admit_retry(
    connection: &mut Transaction<'_, Postgres>,
    lease: &Lease,
    operation: &Operation,
    admission: &CallAdmission<'_>,
    mut predecessor: RetryPredecessor,
    marker: &str,
    rejected_call: Uuid,
) -> Result<Uuid, StoreError> {
    let request = predecessor
        .request
        .as_object_mut()
        .ok_or(StoreError::InvalidRequest(
            "Invalid preceding physical request",
        ))?;
    request.remove("output_retry_of");
    request.remove("codex_retry_of");
    request.remove("manual_recovery_of");
    request.remove("tool_continuation_of");
    // Only the replacement for the failed call shares its request allowance.
    // Subsequent turns keep the fallback columns but spend their own call.
    request.remove("profile_fallback_from_call");
    request.insert(marker.into(), json!(rejected_call));
    let call_id = admit_owned_call(
        connection,
        lease,
        operation,
        &predecessor.request,
        admission,
    )
    .await?;
    if let Some(reason) = predecessor.fallback_reason {
        sqlx::query(
            "UPDATE llm_calls SET fallback_profile_id=$2,fallback_from_llm_id=$3,fallback_reason=$4
             WHERE id=$1",
        )
        .bind(call_id)
        .bind(predecessor.fallback_profile_id)
        .bind(predecessor.fallback_from_llm_id)
        .bind(reason)
        .execute(&mut **connection)
        .await?;
    }
    Ok(call_id)
}
