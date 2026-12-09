use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::PgConnection;
use uuid::Uuid;

use super::{AIResult, DeepClaim, DeepDriver};
use crate::app::incident::{AgentRunFailure, RunOrigin};

pub(super) async fn capture_deep_failure(
    db: &mut PgConnection,
    deep: &DeepClaim,
    result: &AIResult,
    attempt_id: Uuid,
    completed_at: DateTime<Utc>,
) {
    AgentRunFailure {
        run_id: deep.submission_id,
        agent_id: deep.agent_id,
        origin: RunOrigin::Deep {
            session_id: deep.session_id,
            attempt_id,
            attempt_qualified: deep.driver == DeepDriver::ClaudeEmbedded,
        },
        driver_code: deep.driver.code(),
        model_code: &deep.model_code,
        request_limit: deep.request_limit,
        completed_at,
        error: result
            .metadata
            .get("error")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .or_else(|| (!result.result.is_empty()).then_some(result.result.as_str())),
        error_type: result.metadata.get("error_type").and_then(Value::as_str),
        lease: deep.lease_token,
        private_inputs: &[&result.prompt, &result.system_prompt],
    }
    .capture(db)
    .await;
}
