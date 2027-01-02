//! On-demand tool details for a single authorized supervision scope.
//! Run feeds, broadcasts and agent exports retain their compact fingerprints.
use crate::app::inference::work_calls::WorkCalls;
use crate::modules::Turns;
use crate::inference_bindings::Bindings;
use std::collections::BTreeMap;

use super::{CallRead, Uuid, Value};
use crate::{
    app::inference::{round_requests, tool_adapter::ToolAdapter},
    core::crypto::Encryption,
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

pub(in crate::app::inference) async fn attach(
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
    // Open each once and project only the matching, currently visible receipts.
    for ((source, agent, run), selected) in groups {
        let reads = match source {
            Source::Chat(attempt) => {
                round_requests::supervised_tools(db, run, attempt, agent, key).await
            }
            Source::Work(work, attempt) => {
                Turns::supervised_tools(db, work, attempt, run, agent, key).await
            }
        };
        let Ok(reads) = reads else {
            // A missing or invalid sealed record cannot stand in for proof. The
            // immutable public outcome is still useful when details are gone.
            tracing::warn!(%run, "Native tool details unavailable for supervision");
            continue;
        };
        for receipt in Bindings::visible(db, agent, run, reads).await? {
            let Some(&index) = selected.get(&receipt.turn) else {
                continue;
            };
            attach_visible(
                &mut calls[index].tool_calls,
                receipt.operation,
                &receipt.name,
                receipt.arguments,
                receipt.rejected,
                receipt.content,
            );
        }
    }
    Ok(())
}

fn attach_visible(
    tools: &mut Value,
    operation: Uuid,
    name: &str,
    arguments: serde_json::Map<String, Value>,
    rejected: bool,
    content: Value,
) {
    let operation = operation.to_string();
    let status = if rejected { "rejected" } else { "completed" };
    let Some(tool) = tools.as_array_mut().and_then(|tools| {
        tools.iter_mut().find(|t| {
            t["id"] == operation
                && t["name"] == name
                && t["type"] == "function"
                && t["status"] == status
        })
    }) else {
        return;
    };
    if rejected {
        // Invalid proposals and their diagnostics may include private
        // values outside the schema. Keep the public Work outcome.
        tool["arguments"] = serde_json::json!({});
        tool["result"] = serde_json::json!({"error":"Tool call rejected."});
    } else {
        tool["arguments"] = Bindings::projected(&Value::Object(arguments));
        tool["result"] = Bindings::output(content);
    }
}

#[cfg(test)]
include!("../tests/call_read/tools/cases.rs");
