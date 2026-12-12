use super::*;
use regex::Regex;
use std::sync::LazyLock;

fn sensitive(key: &str) -> bool {
    static SEPARATOR: LazyLock<Regex> = LazyLock::new(|| Regex::new("[^a-z0-9]+").unwrap());
    let lower = key.to_ascii_lowercase();
    let normalized = SEPARATOR.replace_all(&lower, "_");
    let name = normalized.trim_matches('_');
    matches!(name, "secret" | "token")
        || name.ends_with("_token")
        || name.ends_with("_secret")
        || [
            "api_key",
            "apikey",
            "authorization",
            "password",
            "passwd",
            "credential",
            "client_secret",
            "private_key",
        ]
        .iter()
        .any(|part| name.contains(*part))
}

pub(super) fn redact(value: &mut Value) {
    static BEARER: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)(bearer\s+)[a-z0-9._~+/=-]{12,}").unwrap());
    match value {
        Value::Object(map) => {
            for (key, child) in map {
                if sensitive(key) {
                    *child = json!("[REDACTED]");
                } else {
                    redact(child);
                }
            }
        }
        Value::Array(rows) => rows.iter_mut().for_each(redact),
        Value::String(text) => {
            if let std::borrow::Cow::Owned(cleaned) = BEARER.replace_all(text, "$1[REDACTED]") {
                *text = cleaned;
            }
        }
        _ => {}
    }
}

fn references(rows: &[Value], prefix: &str, include: impl Fn(&Value) -> bool) -> Vec<String> {
    rows.iter()
        .filter(|row| include(row))
        .filter_map(|row| {
            let id = row["id"]
                .as_str()
                .or_else(|| row["uri"].as_str()?.strip_prefix("galaris://work/"))?;
            Some(format!("{prefix}:{id}"))
        })
        .collect()
}

pub(super) fn collect(
    work: Uuid,
    selected: &Value,
    related: &[Value],
    attempts: &[Value],
    calls: &[Value],
    runs: &[Value],
) -> Value {
    let status = selected["status"].as_str().unwrap_or_default();
    let paused = if selected["paused"] == true {
        "True"
    } else {
        "False"
    };
    let mut signals = vec![json!({"code":"work_state","severity":"info",
        "message":format!("Selected work item is currently {status} (paused={paused})."),
        "evidence":[format!("work:{work}")]})];
    if let Some(error) = selected["last_error"].as_str().filter(|s| !s.is_empty()) {
        signals.push(
            json!({"code":"work_last_error","severity":"high","message":error,
            "evidence":[format!("work:{work}.last_error")]}),
        );
    }
    if status == "SUCCESS" && selected["execution_result"]["success"] == false {
        signals.push(
            json!({"code":"terminal_result_mismatch","severity":"critical",
            "message":"Work status is SUCCESS while its execution result reports failure.",
            "evidence":[format!("work:{work}.status"),format!("work:{work}.execution_result")]}),
        );
    }
    let mut counted = |code: &str, severity: &str, text: &str, evidence: Vec<String>| {
        if !evidence.is_empty() {
            signals.push(json!({"code":code,"severity":severity,"message":format!("{} {text}",evidence.len()),"evidence":evidence}));
        }
    };
    counted(
        "attempt_failures",
        "high",
        "scheduler attempt(s) ended in error, retry, or cancellation.",
        references(attempts, "attempt", |v| {
            matches!(v["status"].as_str(), Some("ERROR" | "RETRY" | "CANCELLED"))
        }),
    );
    counted(
        "llm_call_failures",
        "high",
        "LLM call(s) did not complete successfully.",
        references(calls, "llm_call", |v| {
            !matches!(v["status"].as_str(), Some("completed" | "cancelled"))
        }),
    );
    counted(
        "llm_length_limit",
        "medium",
        "LLM call(s) stopped because of an output length limit.",
        references(calls, "llm_call", |v| v["finish_reason"] == "length"),
    );
    counted(
        "related_work_failures",
        "high",
        "related work(s) ended in ERROR.",
        references(related, "work", |v| v["status"] == "ERROR"),
    );
    counted(
        "active_processes",
        "medium",
        "related process run(s) are still non-terminal.",
        references(runs, "process_run", |v| {
            !matches!(
                v["status"].as_str(),
                Some("success" | "error" | "cancelled")
            )
        }),
    );
    if calls.is_empty() {
        let index = signals
            .iter()
            .position(|v| v["code"] == "related_work_failures" || v["code"] == "active_processes")
            .unwrap_or(signals.len());
        signals.insert(
            index,
            json!({"code":"no_llm_trace","severity":"medium",
            "message":"No persisted LLM call is linked to the selected work item graph.",
            "evidence":[format!("work:{work}")]}),
        );
    }
    Value::Array(signals)
}
