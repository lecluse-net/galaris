//! Validate a complete generation before the dataset transaction. No model or
//! tool is invoked here. Each case gets its own fresh set of simulated receipts.
use std::collections::HashSet;

use serde_json::{Value, json};

use super::super::{case_edit, edit, preview};
use crate::app::lab::worker::candidate::{executor, objective_checks::check_output};

const INVALID: &str = "Invalid synthetic dataset content";

pub(super) fn validate(
    mechanism: &str,
    request: &Value,
    mut content: Value,
    fixed: Option<&Value>,
) -> Result<Value, String> {
    let cases = content["cases"].as_array().ok_or(INVALID)?;
    let count = request["count"].as_u64().ok_or(INVALID)?;
    if cases.len() as u64 != count {
        return Err(format!("Return exactly {count} cases"));
    }
    let mut names = HashSet::new();
    let mut coverage = HashSet::new();
    for case in cases {
        let name = case["name"].as_str().ok_or(INVALID)?.trim();
        if name.is_empty() {
            return Err("Case name cannot be blank".into());
        }
        if !names.insert(caseless::default_case_fold_str(name)) {
            return Err("Case names must be distinct".into());
        }
        for category in case["categories"].as_array().ok_or(INVALID)? {
            coverage.insert(category.as_str().ok_or(INVALID)?);
        }
    }
    let categories = request["categories"]
        .as_array()
        .ok_or(INVALID)?
        .iter()
        .filter_map(Value::as_str)
        .collect::<HashSet<_>>();
    if coverage != categories {
        return Err("Cover every selected category and only selected categories".into());
    }
    let parameters = edit::parameters(mechanism, content["parameters"].take())
        .map_err(|_| "Invalid shared parameters for the selected mechanism")?;
    if fixed.is_some_and(|expected| *expected != parameters) {
        return Err(
            "Preserve the supplied shared_parameters exactly; adapt cases to this context".into(),
        );
    }
    let mut seen = Vec::new();
    for case in content["cases"].as_array_mut().ok_or(INVALID)? {
        let name = case["name"].as_str().ok_or(INVALID)?.trim().to_owned();
        let (input, mut native) =
            preview::resolved_inputs(mechanism, &parameters, &case["input_data"]).map_err(
                |_| format!("{name}: Invalid input or context for the selected mechanism"),
            )?;
        // Compare after filling context defaults. Object key order is irrelevant.
        if seen.contains(&input) {
            return Err("Each case needs a distinct tested input or context".into());
        }
        seen.push(input.clone());
        let output = reference(mechanism, &native, case["expected_output"].take())
            .map_err(|detail| format!("{name}: {detail}"))?;
        if mechanism == "work_analysis" {
            let dossier = native["dossier"].take();
            native = parameters.clone();
            native
                .as_object_mut()
                .ok_or(INVALID)?
                .extend(dossier.as_object().ok_or(INVALID)?.clone());
        }
        case["name"] = Value::String(name);
        case["input_data"] = input;
        case["expected_output"] = output;
        case["native"] = native;
    }
    content["parameters"] = parameters;
    Ok(content)
}

fn reference(mechanism: &str, native: &Value, output: Value) -> Result<Value, String> {
    let mut output = case_edit::validate_output(mechanism, output)
        .map_err(|_| "Output does not match the declared contract")?;
    let kind = mechanism.strip_suffix("_executor");
    if let Some(kind) = kind {
        preview::executor::candidate(kind, native).map_err(|_| "Invalid executor prompt")?;
        output = executor_output(&output)?;
    } else if matches!(mechanism, "work_analysis" | "topic_classification") {
        preview::prompts(mechanism, &json!({}), native).map_err(|_| "Invalid case prompt")?;
    }
    let checks = check_output(mechanism, native, &output, &Value::Null);
    let mut errors: Vec<_> = checks
        .as_array()
        .ok_or(INVALID)?
        .iter()
        .filter(|check| check["passed"] != true)
        .filter_map(|check| check["detail"].as_str())
        .collect();
    if mechanism == "memory_extraction" {
        let allowed = native["existing_memories"]
            .as_array()
            .ok_or(INVALID)?
            .iter()
            .map(|v| {
                v["id"]
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| v["id"].to_string())
            })
            .collect::<HashSet<_>>();
        if ["relevant_memory_ids", "ranked_memory_ids"]
            .iter()
            .any(|key| {
                output[*key].as_array().is_none_or(|ids| {
                    ids.iter()
                        .any(|id| id.as_str().is_none_or(|id| !allowed.contains(id)))
                })
            })
        {
            errors.push("Memory references must belong to the supplied corpus");
        }
    }
    if let Some(kind) = kind
        && let Err(detail) = executor::validate_reference(kind, native, &output)
    {
        errors.push(detail);
    }
    if !errors.is_empty() {
        return Err(errors.join("; "));
    }
    Ok(output)
}

// Generated executor examples have a stricter contract than the general
// editor. Only declared action, reply, calls and results are persisted.
fn executor_output(output: &Value) -> Result<Value, &'static str> {
    const ERROR: &str =
        "Executor outputs require action, response, tool_calls and matching tool_results";
    if !matches!(
        output["action"].as_str(),
        Some("reply" | "start_work" | "start_process" | "read_status" | "use_tool")
    ) || output["response"].as_str().is_none_or(str::is_empty)
    {
        return Err(ERROR);
    }
    let mut normalized = json!({"action":output["action"],"response":output["response"]});
    for field in ["tool_calls", "tool_results"] {
        let mut rows = Vec::new();
        for row in output[field].as_array().ok_or(ERROR)? {
            let name = row["name"].as_str().ok_or(ERROR)?;
            let arguments = row["arguments"].as_object().ok_or(ERROR)?;
            let mut item = json!({"name":name,"arguments":arguments});
            if field == "tool_results" {
                item["result"] = row.get("result").ok_or(ERROR)?.clone();
            }
            rows.push(item);
        }
        normalized[field] = Value::Array(rows);
    }
    Ok(normalized)
}

#[cfg(test)]
#[path = "../../tests/datasets/synthetic/content/mod.rs"]
mod tests;
