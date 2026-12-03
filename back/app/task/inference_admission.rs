//! Fence the current Task attempt in the caller's PostgreSQL transaction.

use galaris_database::{Postgres, Row, Transaction, query, query_scalar};
use galaris_llm::call_admission::{TaskAuthorizer, TaskBinding, TaskCall, TaskDenial};
use serde_json::{Value, json};

pub struct TaskAuthorization;

impl TaskAuthorizer for TaskAuthorization {
    async fn authorize(
        tx: &mut Transaction<'_, Postgres>,
        call: TaskCall<'_>,
    ) -> Result<Result<Option<i32>, TaskDenial>, galaris_database::Error> {
        // FOR SHARE matches the contextual writer's lock mode. Check time
        // after the lock rather than accepting a lease that expired while queued.
        let row = query(
            "SELECT t.requester_user_id, t.lease_expires_at::text AS lease_until,
                    a.data->'agent_run' AS admitted,
                    t.data->'_agent_run_identity' = a.data->'agent_run' AS same_identity,
                    a.data->'agent_checkpoint'->'request_run_id' AS checkpoint_run,
                    a.data->'agent_checkpoint'->>'status' AS checkpoint_status
             FROM public.tasks t JOIN public.task_attempts a ON a.task_id = t.id
             WHERE t.id = $1::text::uuid AND t.agent_id = $3 AND a.id = $2::text::uuid
               AND t.status = 'EXEC' AND NOT t.paused AND NOT t.cancel_requested
               AND t.deleted_at IS NULL AND t.lease_token = a.lease_token
               AND a.status = 'CLAIMED' AND a.finished_at IS NULL
             FOR SHARE OF t, a",
        )
        .bind(call.task_id)
        .bind(call.attempt_id)
        .bind(call.agent_id)
        .fetch_optional(&mut **tx)
        .await?;
        let Some(row) = row else {
            return Ok(Err(TaskDenial::Inactive));
        };
        let lease: Option<&str> = row.try_get("lease_until")?;
        if !query_scalar::<_, bool>(
            "SELECT coalesce($1::text::timestamptz > clock_timestamp(), false)",
        )
        .bind(lease)
        .fetch_one(&mut **tx)
        .await?
        {
            return Ok(Err(TaskDenial::Inactive));
        }

        let admitted: Option<Value> = row.try_get("admitted")?;
        let Some(admitted) = admitted.filter(Value::is_object) else {
            return Ok(Err(TaskDenial::MissingRun));
        };
        if admitted["request_run_id"].as_str() != Some(call.run_id)
            || row.try_get::<Option<bool>, _>("same_identity")? != Some(true)
        {
            return Ok(Err(TaskDenial::WrongRun));
        }
        let driver = admitted["driver_code"].as_str();
        if call.model_loop {
            let checkpoint_run: Option<Value> = row.try_get("checkpoint_run")?;
            if checkpoint_run.as_ref().and_then(Value::as_str) == Some(call.run_id) {
                match row.try_get::<Option<&str>, _>("checkpoint_status")? {
                    Some("waiting_for_children") => return Ok(Err(TaskDenial::WaitingChildren)),
                    Some("waiting_for_console_receipt") => {
                        return Ok(Err(TaskDenial::ConsoleReceipt));
                    }
                    Some("waiting_for_authorization")
                        if matches!(driver, Some("claude_embedded" | "rust_task_pilot")) =>
                    {
                        return Ok(Err(TaskDenial::ToolAuthorization));
                    }
                    _ => {}
                }
            }
        }
        match call.binding {
            TaskBinding::Embedded {
                model_id,
                model_code,
                reasoning_effort,
                executor_profile_effort,
            } => {
                if admitted["model_id"] != json!(model_id)
                    || admitted["model_code"].as_str() != Some(model_code)
                    || admitted["reasoning_effort"] != json!(reasoning_effort)
                    || admitted["executor_profile_effort"] != json!(executor_profile_effort)
                {
                    return Ok(Err(TaskDenial::WrongModel));
                }
            }
            TaskBinding::Internal if driver != Some("internal") => {
                return Ok(Err(TaskDenial::WrongDriver));
            }
            TaskBinding::Internal => {}
        }
        Ok(Ok(row.try_get("requester_user_id")?))
    }
}
