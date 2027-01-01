use super::{checkpoints, visible};
use crate::app::work::has_manual_hold;
use serde_json::{Value, json};

fn wait(node: &Value, marker: &Value) -> Value {
    let kind = if !marker.is_object() {
        "DELEGATED_WORK"
    } else {
        match marker["kind"].as_str().map(str::trim) {
            Some("process") => "PROCESS",
            Some("goal_referrer") => "HUMAN_REPLY",
            _ => "AGENT_REPLY",
        }
    };
    let mut wait = json!({"kind":kind,"status":"PENDING","coordination_work_id":node["id"],
        "response_work_id":null,"question":visible(node["objective"].as_str().unwrap_or_default())});
    if kind == "DELEGATED_WORK" {
        wait["target_agent_id"] = node["agent_id"].clone();
        return wait;
    }
    wait["response_work_id"] = node["resolved_by"].clone();
    for key in [
        "peer_user_id",
        "peer_display",
        "room_id",
        "asked_at",
        "deadline",
        "run_id",
        "process_label",
    ] {
        let field = if key == "run_id" {
            "process_run_id"
        } else {
            key
        };
        match &marker[key] {
            Value::String(s) if !s.is_empty() => wait[field] = s.clone().into(),
            Value::Number(n) => wait[field] = n.to_string().into(),
            _ => {}
        }
    }
    wait
}

pub(super) fn annotate(row: &mut Value) {
    let ops = row["_operations"].take();
    let reasons = row["_reasons"].take();
    let reasons = reasons.as_array().cloned().unwrap_or_default();
    let leased = row["_leased"] == true;
    let paused = row["_paused"] == true;
    let phase = row["phase"].as_str().unwrap_or_default();
    let terminal = matches!(phase, "SUCCESS" | "ERROR");
    let mut waits = Vec::new();
    if !terminal && row["_question"] == true {
        waits.push(json!({"kind":"HUMAN_REPLY","status":"PENDING"}));
    }
    if !terminal && row["_own_wait"].is_object() {
        waits.push(wait(&ops, &row["_own_wait"]));
    }
    let mut delegated = false;
    let mut planned_child = false;
    for child in ops["children"].as_array().into_iter().flatten() {
        if child["delegated"] == true {
            delegated = true;
        } else if child["planned"] == true {
            planned_child = true;
        }
        if child["marker"].is_object() || child["delegated"] == true {
            waits.push(wait(child, &child["marker"]));
        }
    }
    if !terminal && (row["_approval"] == true || reasons.iter().any(|r| r == "approval")) {
        waits.push(json!({"kind":"APPROVAL","status":"PENDING"}));
    }
    if reasons.iter().any(|r| r == "clarify") {
        let questions = row["_clarifications"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join("\n");
        waits.push(json!({"kind":"CLARIFICATION","status":"PENDING","question":questions}));
    }
    if reasons.iter().any(|r| r == "plan") {
        waits.push(json!({"kind":"PLAN_STEP","status":"PENDING"}));
    }
    let state = if terminal {
        "TERMINAL"
    } else if paused && has_manual_hold(&reasons) {
        "PAUSED"
    } else if paused || !waits.is_empty() {
        "WAITING"
    } else if leased {
        "RUNNING"
    } else {
        "QUEUED"
    };
    let peer = row["parent_work_id"] == row["source_work_id"]
        && ops["requester_agent_id"].is_number()
        && ops["requester_agent_id"] != ops["agent_id"]
        && ops["delegated"] == true;
    let replacement = ops["replacement"]
        .as_object()
        .is_some_and(|v| !v.is_empty());
    let blocker = if replacement && ops["replacement"]["state"] != "confirmed" {
        Some("A replacement is waiting for its predecessor to stop.")
    } else if !row["parent_work_id"].is_null() && !peer {
        Some("Only root or peer-delegated WorkItems can be amended.")
    } else if terminal {
        Some("Terminal WorkItems cannot be amended.")
    } else if ops["planned"] == true {
        Some("A work item with a materialized plan cannot be amended safely.")
    } else if planned_child {
        Some("A work item with active delegated or planned children cannot be amended safely.")
    } else {
        checkpoints::blocker(&ops, leased)
    };
    let mut snapshot = json!({"operational_state":state,"resume_phase":phase,"pause_reasons":reasons,
        "waits":waits,"amendable":blocker.is_none(),"amend_blocker":blocker,
        "amendment_application":if delegated{"after_children"}else{"immediate"}});
    if replacement {
        let source = row["source_work_id"].as_str().unwrap_or("None");
        snapshot["replacement"] = json!({"state":ops["replacement"]["state"],
            "predecessor_uri":format!("galaris://work/{source}")});
    }
    row["operational"] = snapshot;
    row["pause_pending"] = (leased && state == "PAUSED").into();
}
