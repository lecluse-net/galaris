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
            // Approval resumes can replay earlier receipts. Keep argument
            // values, provider IDs and tool output inside the sealed record.
            let operation = receipt.call.operation_id;
            let key = format!("native-tool:{run}:{operation}");
            let code = receipt.rejection_code();
            if code == Some("permission_denied") {
                continue;
            }
            let mut trace = serde_json::Map::new();
            trace.insert("source".into(), json!("agent_driver.tool_event"));
            trace.insert("operation_id".into(), json!(operation));
            if matches!(receipt.call.tool_name.as_str(), "file_read" | "file_info" | "file_search") {
                let args = &receipt.call.arguments;
                trace.insert("file_request".into(), json!({
                    "uri_present": args.contains_key("uri"),
                    "uri_nonempty": args.get("uri").and_then(|v| v.as_str()).is_some_and(|s| !s.trim().is_empty()),
                    "path_present": args.contains_key("path"),
                    "cursor_present": args.contains_key("cursor"),
                    "query_present": args.contains_key("query"),
                    "argument_count": args.len(),
                }));
            }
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
                        Some("not_found") => "Team not found.",
                        Some("resource_unavailable") => "Resource unavailable in the authorized scope.",
                        Some("file_unavailable") => "Managed file unavailable.",
                        Some("memory_unavailable") => "Memory unavailable.",
                        Some("document_unavailable") => "Document or folder unavailable.",
                        Some("documentation_unavailable") => "Documentation source unavailable.",
                        Some("invalid_cursor") => "Invalid or expired cursor.",
                        Some("session_not_found") => "Browser session not found.",
                        Some("dns_failed") => "Browser destination DNS resolution failed.",
                        Some("capacity_reached") => "Browser executor capacity reached.",
                        _ => "Tool call rejected.",
                    },
                    retryable: match code {
                        Some("invalid_arguments" | "invalid_batch") => Some(true),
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
                    trace,
                    ..Default::default()
                },
            )
            .await?;
        }
        Ok(())
    })
    .await;
}
