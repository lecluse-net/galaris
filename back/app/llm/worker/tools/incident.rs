use super::Read;
use crate::app::incident::{FailureEvent, Kind, observe, record};
use serde_json::json;
use sqlx::{FromRow, PgConnection};
use uuid::Uuid;

#[derive(FromRow)]
struct Origin {
    work_id: Option<Uuid>,
    work_attempt_id: Option<Uuid>,
    conversation_round_id: Option<Uuid>,
    process_run_id: Option<Uuid>,
    provider_code: Option<String>,
    effective_model: String,
}

pub(super) async fn capture(
    db: &mut PgConnection,
    turn: Uuid,
    agent: i32,
    run: Uuid,
    driver: &'static str,
    receipts: &[Read],
) {
    observe(db, turn, async |db| {
        let origin: Origin = sqlx::query_as(
            "SELECT work_id,work_attempt_id,conversation_round_id,process_run_id,
                    provider_code,effective_model
             FROM public.llm_calls WHERE id=$1 AND agent_id=$2 AND agent_run_id=$3",
        )
        .bind(turn)
        .bind(agent)
        .bind(run)
        .fetch_one(&mut *db)
        .await?;
        for receipt in receipts.iter().filter(|receipt| receipt.rejected) {
            // Approval resumes can replay earlier receipts. Only the local operation
            // ID leaves the sealed record, never provider IDs, arguments or output.
            let operation = receipt.call.operation_id;
            let key = format!("native-tool:{run}:{operation}");
            let code = receipt.rejection_code();
            record(
                db,
                FailureEvent {
                    idempotency_key: &key,
                    kind: Kind::Tool,
                    phase: "tool_execution",
                    error_type: "ToolCallError",
                    error_code: code,
                    error_message: match code {
                        Some("invalid_arguments") => "Invalid tool arguments.",
                        Some("invalid_batch") => "Tool must run in a separate turn.",
                        Some("permission_denied") => "Tool approval declined or expired.",
                        Some("not_found") => "Team not found.",
                        _ => "Tool call rejected.",
                    },
                    retryable: match code {
                        Some("invalid_arguments" | "invalid_batch") => Some(true),
                        Some("permission_denied") => Some(false),
                        _ => None,
                    },
                    work_id: origin.work_id,
                    work_attempt_id: origin.work_attempt_id,
                    conversation_round_id: origin.conversation_round_id,
                    process_run_id: origin.process_run_id,
                    llm_call_id: Some(turn),
                    agent_id: Some(agent),
                    run_uuid: Some(run),
                    driver_code: Some(driver),
                    provider_code: origin.provider_code.as_deref(),
                    model_code: Some(&origin.effective_model),
                    tool_name: Some(&receipt.call.tool_name),
                    trace: [
                        ("source".into(), json!("agent_driver.tool_event")),
                        ("operation_id".into(), json!(operation)),
                    ]
                    .into_iter()
                    .collect(),
                    ..Default::default()
                },
            )
            .await?;
        }
        Ok(())
    })
    .await;
}
