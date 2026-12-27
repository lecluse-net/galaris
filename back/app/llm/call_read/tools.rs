//! On-demand tool details for a single authorized supervision scope.
//! Run feeds, broadcasts and agent exports retain their compact fingerprints.
use std::collections::BTreeMap;

use super::{CallRead, Uuid, Value};
use crate::{
    app::{
        conversation::execution::directory, harness::checkpoint::effects::EffectCall,
        mcp::native::trace, work::execution::checkpoint,
    },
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
    // Open each once and project only the matching, currently visible receipts.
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
            attach_visible(
                &mut calls[index].tool_calls, receipt.call, receipt.rejected, receipt.content,
            );
        }
    }
    Ok(())
}

fn attach_visible(tools: &mut Value, call: EffectCall, rejected: bool, content: Value) {
    let operation = call.operation_id.to_string();
    let status = if rejected { "rejected" } else { "completed" };
    let Some(tool) = tools.as_array_mut().and_then(|tools| {
        tools.iter_mut().find(|t| {
            t["id"] == operation
                && t["name"] == call.tool_name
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
        tool["arguments"] = trace::projected(&Value::Object(call.arguments));
        tool["result"] = trace::output(content);
    }
}

#[test]
fn supervised_tool_details_preserve_large_results_and_redact_private_values() {
    use serde_json::json;
    let call = EffectCall {
        operation_id: Uuid::new_v4(),
        turn_id: Uuid::new_v4(),
        tool_call_id: "synthetic".into(),
        tool_name: "file_read".into(),
        arguments: serde_json::Map::from_iter([
            ("path".into(), json!("report")),
            ("password".into(), json!("synthetic")),
        ]),
        policy: Default::default(),
    };
    let mut tools = json!([
        {"id":call.operation_id,"name":"file_read","type":"function","status":"completed"},
        {"id":call.operation_id,"name":"file_read","type":"function","status":"rejected"},
        {"id":Uuid::new_v4(),"name":"file_read","type":"function","status":"completed"}
    ]);
    let length = 8 * 1024 * 1024 + 1;
    let content = json!({"text":"x".repeat(length), "password":"synthetic"});
    attach_visible(&mut tools, call.clone(), false, content);
    assert_eq!(tools[0]["result"]["text"].as_str().unwrap().len(), length);
    assert_eq!(tools[0]["result"]["password"], "[redacted]");
    assert_eq!(tools[0]["arguments"], json!({"path":"report","password":"[redacted]"}));
    assert!(tools[1].get("result").is_none());
    attach_visible(&mut tools, call, true, json!("sensitive diagnostic"));
    assert_eq!(tools[1]["result"], json!({"error":"Tool call rejected."}));
    assert_eq!(tools[1]["arguments"], json!({}));
    assert!(tools[2].get("result").is_none());
}
