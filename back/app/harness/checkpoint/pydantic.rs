//! Recovery policy for the historical internal driver. A reconcilable
//! journal requires its effect owner to check receipts before continuation.
use super::{CheckpointFormat, checkpoint_format, validate_envelope};
use serde_json::Value;
use uuid::Uuid;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Recovery {
    Safe,
    Reconcile,
    Unsafe,
}

/// Unknown formats belong to their own drivers. Never infer that a missing
/// Rust continuation path means that a different driver lost its state.
pub(crate) fn assess(checkpoint: &Value) -> Option<Recovery> {
    let run = checkpoint["runtime_run_id"].as_str()?;
    validate_envelope(checkpoint, "internal", run).ok()?;
    let data = &checkpoint["data"];
    match checkpoint_format(data, "internal").ok()? {
        CheckpointFormat::Pydantic(_) => Some(assess_journal(data)),
        _ => None,
    }
}

fn uuid(value: &Value) -> bool {
    value.as_str().is_some_and(|s| Uuid::parse_str(s).is_ok())
}

pub(crate) fn assess_journal(data: &Value) -> Recovery {
    let Some(version @ 1..=5) = data["version"].as_u64() else {
        return Recovery::Unsafe;
    };
    let mut unresolved = false;
    let marked = data["resume_reconcilable"] == true;
    let effects: &[Value] = match data.get("effects") {
        None => &[],
        Some(Value::Array(items)) => items,
        _ => return Recovery::Unsafe,
    };
    for effect in effects {
        let policy = effect
            .get("effect_policy")
            .map_or(Some("non_idempotent"), Value::as_str);
        let non_idempotent = match policy {
            Some("non_idempotent") => true,
            Some("read" | "idempotent") => false,
            _ => return Recovery::Unsafe,
        };
        let operation = uuid(&effect["operation_id"]) && effect["tool_name"].is_string();
        let mcp = operation && uuid(&effect["mcp_dispatch_attempt"]);
        let rejected = effect["outcome"] == "rejected";
        let document = operation
            && (matches!(effect["status"].as_str(), Some("started" | "outcome_unknown"))
                || effect["status"] == "error_reported" && effect["outcome"] == "unknown")
            && effect["native_document_creation"] == true
            && effect["tool_name"] == "file_create"
            && matches!(
                effect["arguments"]["path"].as_str(),
                Some("document://" | "data://")
            );
        let ambiguous = match effect["status"].as_str() {
            Some("started" | "outcome_unknown") => true,
            Some("failed") => !rejected,
            Some("completed") => false,
            Some("interrupted") if !non_idempotent => false,
            Some("not_dispatched") if version == 5 && mcp && rejected => false,
            Some("error_reported")
                if version >= 4
                    && (rejected || effect["outcome"] == "unknown")
                    && effect["result"]["schema"] == "galaris.tool-error/v1"
                    && effect["result"]["status"] == "error"
                    && effect["result"]["outcome"] == effect["outcome"] =>
            {
                document && !rejected
            }
            Some("waiting_for_authorization")
                if version == 5
                    && rejected
                    && effect["authorization_request_id"]
                        .as_str()
                        .is_some_and(|s| !s.is_empty()) =>
            {
                false
            }
            _ => return Recovery::Unsafe,
        };
        if !non_idempotent || !ambiguous {
            continue;
        }
        unresolved = true;
        let console = marked
            && matches!(
                effect["tool_name"].as_str(),
                Some("console_exec" | "console_start")
            )
            && ["operation_id", "recovery_scope"]
                .iter()
                .all(|key| effect[*key].as_str().is_some_and(|s| !s.is_empty()));
        let receipt = version == 5
            && ((document && (marked || effect["status"] == "error_reported"))
                || marked && (mcp || operation && effect["mcp_receipt"] == true));
        if version < 3 || !(console || receipt) {
            return Recovery::Unsafe;
        }
    }
    if unresolved {
        Recovery::Reconcile
    } else if data["resume_safe"] == true {
        Recovery::Safe
    } else {
        Recovery::Unsafe
    }
}
