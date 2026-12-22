//! On-demand tool details for a single authorized supervision scope.
//! Run feeds, broadcasts and agent exports retain their compact fingerprints.
use std::collections::BTreeMap;

use super::{CallRead, Uuid, Value};
use crate::{
    app::{conversation::execution::directory, mcp::native::trace, work::execution::checkpoint},
    core::params::crypto::Encryption,
};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Source {
    Chat(Uuid),
    Work(Uuid, Uuid),
}

impl Source {
    fn of(call: &CallRead, run: Uuid) -> Option<Self> {
        if call.usage["trace_retention"] == "expired"
            || call.tool_calls.as_array()?.is_empty()
            || call.deep_submission_id.is_some()
        {
            return None;
        }
        match (
            call.purpose.as_deref(),
            call.conversation_round_id,
            call.work_id,
        ) {
            (Some("conversation.text"), Some(round), None) if round == run => {
                Some(Self::Chat(call.inference_attempt_id?))
            }
            (Some("agent.exec"), None, Some(work)) => Some(Self::Work(work, call.work_attempt_id?)),
            _ => None,
        }
    }
}

pub(in crate::app::llm) async fn attach(
    db: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    key: Option<&Encryption>,
    calls: &mut [CallRead],
) -> Result<(), sqlx::Error> {
    let Some(key) = key else { return Ok(()) };
    let mut groups = BTreeMap::new();
    for (index, call) in calls.iter().enumerate() {
        let (Some(run), Some(agent)) = (call.agent_run_id, call.agent_id) else {
            continue;
        };
        if let Some(source) = Source::of(call, run) {
            groups
                .entry((source, agent, run))
                .or_insert_with(BTreeMap::new)
                .insert(call.id, index);
        }
    }
    // A Work can have many physical calls sharing one sealed checkpoint.
    // Open each once and keep the response bounded independently of tool count.
    let mut remaining = 8 * 1024 * 1024;
    for ((source, agent, run), selected) in groups {
        let reads = match source {
            Source::Chat(attempt) => {
                directory::supervised_tools(db, run, attempt, agent, key).await
            }
            Source::Work(work, attempt) => {
                checkpoint::supervised_tools(db, work, attempt, run, agent, key).await
            }
        };
        let Ok(reads) = reads else {
            // A missing or invalid sealed record cannot stand in for proof. The
            // immutable public outcome is still useful when details are gone.
            tracing::warn!(%run, "Native tool details unavailable for supervision");
            continue;
        };
        for receipt in trace::visible(db, agent, run, reads).await? {
            let Some(&index) = selected.get(&receipt.call.turn_id) else {
                continue;
            };
            let operation = receipt.call.operation_id.to_string();
            let status = if receipt.rejected {
                "rejected"
            } else {
                "completed"
            };
            let Some(tool) = calls[index].tool_calls.as_array_mut().and_then(|tools| {
                tools.iter_mut().find(|t| {
                    t["id"] == operation
                        && t["name"] == receipt.call.tool_name
                        && t["type"] == "function"
                        && t["status"] == status
                })
            }) else {
                continue;
            };
            let (arguments, result) = if receipt.rejected {
                // Invalid proposals and their diagnostics may include private
                // values outside the schema. Keep the public Work outcome.
                (
                    serde_json::json!({}),
                    serde_json::json!({"error":"Tool call rejected."}),
                )
            } else {
                (
                    trace::projected(&Value::Object(receipt.call.arguments), 0),
                    trace::output(receipt.content),
                )
            };
            let size = arguments.to_string().len() + result.to_string().len();
            if size > remaining {
                return Ok(());
            }
            remaining -= size;
            tool["arguments"] = arguments;
            tool["result"] = result;
        }
    }
    Ok(())
}
