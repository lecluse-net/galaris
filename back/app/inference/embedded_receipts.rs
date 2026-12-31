//! Read physical accounting for one admitted Claude invocation.

use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

use crate::app::inference::contracts::{
    AIResult, InferenceError, InferenceOrigin, InferenceRequest, Usage,
};

use super::store::usage_for_calls;

/// Older Deep events only recorded "provider". Refine them only for the
/// owner and an unambiguous single call, without exposing receipt contents.
pub(crate) async fn deep_schema_rejections(
    db: &mut sqlx::PgConnection,
    requester: i32,
    submissions: &[Uuid],
) -> Result<Vec<Uuid>, sqlx::Error> {
    if submissions.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_scalar(
        "SELECT c.deep_submission_id FROM public.llm_calls c
         WHERE c.deep_submission_id = ANY($1) AND c.requester_user_id=$2 AND c.deleted_at IS NULL
         GROUP BY c.deep_submission_id
         HAVING count(*)=1 AND bool_and(c.status='failed' AND EXISTS (
             SELECT FROM public.llm_call_events e WHERE e.call_id=c.id AND e.payload->>'kind'='result'
             AND e.payload#>>'{result,metadata,provider_error_code}'='invalid_function_parameters'
         ))",
    )
    .bind(submissions)
    .bind(requester)
    .fetch_all(db)
    .await
}

pub(crate) struct EmbeddedReceiptScope {
    run_id: Uuid,
    agent_id: i32,
    llm_id: i32,
    origin: InferenceOrigin,
    purpose: String,
    admitted_at: DateTime<Utc>,
    inference_attempt: Option<Uuid>,
}

impl EmbeddedReceiptScope {
    pub(crate) fn new(
        request: &InferenceRequest,
        agent_id: i32,
        admitted_at: DateTime<Utc>,
        inference_attempt: Option<Uuid>,
    ) -> Self {
        Self {
            run_id: request.run_id,
            agent_id,
            llm_id: request.llm_id,
            origin: request.origin,
            purpose: request.purpose.clone(),
            admitted_at,
            inference_attempt,
        }
    }

    pub(crate) async fn account(
        &self,
        pool: &PgPool,
        result: &mut AIResult,
    ) -> Result<(), InferenceError> {
        let (work_id, work_attempt_id, deep_session_id, deep_submission_id, correlation) =
            match self.origin {
                InferenceOrigin::Work {
                    work_id,
                    attempt_id,
                } => (
                    Some(work_id),
                    Some(attempt_id),
                    None,
                    None,
                    format!("work:{work_id}:attempt:{attempt_id}"),
                ),
                InferenceOrigin::Deep {
                    session_id,
                    submission_id,
                } => (
                    None,
                    None,
                    Some(session_id),
                    Some(submission_id),
                    format!("deep:{session_id}:submission:{submission_id}"),
                ),
                _ => return Err(InferenceError::Forbidden),
            };
        let mut transaction = pool.begin().await.map_err(|_| InferenceError::Storage)?;
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
            .execute(&mut *transaction)
            .await
            .map_err(|_| InferenceError::Storage)?;

        // A resumed turn may share the same domain run and admission window.
        // The gateway owns its physical calls and keeps inference_attempt_id
        // null. The request event identifies their signed parent.
        let rows: Vec<(Uuid, String, Option<String>)> = sqlx::query_as(
            "SELECT c.id, c.status,
                    CASE WHEN c.work_attempt_id IS NOT NULL AND c.status='completed'
                              AND c.finish_reason='tool_use'
                              AND c.tool_calls#>>'{0,status}' IN ('completed','rejected')
                         THEN c.tool_calls#>>'{0,name}' END
             FROM public.llm_calls c
             LEFT JOIN public.llm_call_events e ON e.call_id=c.id AND e.sequence=1
             WHERE agent_run_id = $1 AND agent_id = $2 AND llm_id = $3
               AND purpose = $4 AND correlation_ref = $5
               AND work_id IS NOT DISTINCT FROM $6
               AND work_attempt_id IS NOT DISTINCT FROM $7
               AND deep_session_id IS NOT DISTINCT FROM $8
               AND deep_submission_id IS NOT DISTINCT FROM $9
               AND started_at >= $10 AND inference_attempt_id IS NULL
               AND (e.payload#>>'{producer,parent,attempt_id}') IS NOT DISTINCT FROM $11::uuid::text
             ORDER BY c.started_at, c.id",
        )
        .bind(self.run_id)
        .bind(self.agent_id)
        .bind(self.llm_id)
        .bind(&self.purpose)
        .bind(correlation)
        .bind(work_id)
        .bind(work_attempt_id)
        .bind(deep_session_id)
        .bind(deep_submission_id)
        .bind(self.admitted_at)
        .bind(self.inference_attempt)
        .fetch_all(&mut *transaction)
        .await
        .map_err(|_| InferenceError::Storage)?;

        let ids: Vec<_> = rows.iter().map(|(id, ..)| *id).collect();
        let measurement = if ids.is_empty() {
            None
        } else {
            Some(
                usage_for_calls(&mut transaction, &ids)
                    .await
                    .map_err(|_| InferenceError::Storage)?,
            )
        };
        // Only the last call of this signed attempt can explain a failed
        // Deep turn. An earlier rejection may already have been recovered.
        if deep_submission_id.is_some()
            && !result.success
            && let Some((call, status, _)) = rows.last()
            && status == "failed"
        {
            let metadata: Option<Value> = sqlx::query_scalar(
                "SELECT coalesce(payload#>'{result,metadata}', '{}'::jsonb) FROM public.llm_call_events
                 WHERE call_id=$1 AND payload->>'kind'='result'
                 ORDER BY sequence DESC LIMIT 1",
            )
            .bind(call)
            .fetch_optional(&mut *transaction)
            .await
            .map_err(|_| InferenceError::Storage)?;
            if let Some(metadata) = metadata {
                result.metadata.insert("provider_call_failed".into(), json!(true));
                if let Some(status @ 400..=599) = metadata["provider_http_status"].as_u64() {
                    result.metadata.insert("provider_http_status".into(), json!(status));
                }
                if let Some(code) = metadata["provider_error_code"].as_str() {
                    result.metadata.insert("provider_error_code".into(), json!(code));
                }
            }
        }
        transaction
            .commit()
            .await
            .map_err(|_| InferenceError::Storage)?;
        project(result, &rows, ids, measurement)
    }
}

fn project(
    result: &mut AIResult,
    rows: &[(Uuid, String, Option<String>)],
    ids: Vec<Uuid>,
    measurement: Option<(f64, Usage)>,
) -> Result<(), InferenceError> {
    // Work permits one tool per physical turn and never streams its private
    // callback. Keep each settled name once, in first-use order, including
    // effects committed before a later model failure. Deep has its own stream.
    let mut names = Vec::new();
    let mut count = 0;
    for name in rows.iter().filter_map(|(_, _, name)| name.as_ref()) {
        count += 1;
        if !names.contains(name) {
            names.push(name.clone());
        }
    }
    if count > 0 {
        result.tools_used = names;
        result.usage.tool_calls = count;
    }
    if let Some((cost, mut usage)) = measurement {
        usage.tool_calls = result.usage.tool_calls;
        result.cost = cost;
        result.usage = usage;
        result.metadata.insert("llm_call_ids".into(), json!(ids));
    }
    if result.success
        && (!rows.iter().any(|(_, status, _)| status == "completed")
            || rows.iter().any(|(_, status, _)| status == "running"))
    {
        return Err(InferenceError::Protocol(
            "Claude Agent completed without settled provider accounting.",
        ));
    }
    Ok(())
}

#[cfg(test)]
#[path = "tests/embedded_receipts/mod.rs"]
mod tests;
