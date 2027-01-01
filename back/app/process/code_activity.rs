//! Build the frozen code activity and its invocation-scoped handles.
use super::execution_plan::Plan;
use serde_json::{Map, Value, json};
use uuid::Uuid;

use super::capabilities::Program;

/// Expose run-local URIs in place of the private provider identifiers.
/// A variable and the launch manifest may point to the same attachment.
pub(super) fn input_files(
    snapshot: &Value,
    native: &Value,
    inputs: &Map<String, Value>,
) -> Vec<Value> {
    let mut list = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    let mut add = |uri: &str, description: &str| {
        if seen.insert(uri.to_owned()) {
            list.push(json!({"uri":uri,"description":description}));
        }
    };
    if snapshot["native_import"] == true {
        for item in snapshot["files"].as_array().into_iter().flatten() {
            if let Some(uri) = item["attachment_uri"].as_str() {
                add(uri, item["description"].as_str().unwrap_or_default());
            }
        }
    }
    for item in native["workspace_files"].as_array().into_iter().flatten() {
        if let Some(uri) = item["uri"].as_str() {
            add(uri, item["description"].as_str().unwrap_or_default());
        }
    }
    for item in super::execution_plan::resource_list(inputs) {
        if let Some(uri) = item["uri"].as_str() {
            add(uri, "");
        }
    }
    list
}

pub(super) fn output_files(receipt: &Value) -> Option<Vec<Value>> {
    let Some(value) = receipt.get("output_files") else {
        return Some(Vec::new());
    };
    value
        .as_array()?
        .iter()
        .map(|item| {
            let uri = item["uri"].as_str()?;
            if uri.trim().is_empty()
                || uri.contains('\0')
                || item
                    .as_object()?
                    .keys()
                    .any(|key| !matches!(key.as_str(), "uri" | "description"))
            {
                return None;
            }
            let description = match item.get("description") {
                None | Some(Value::Null) => String::new(),
                Some(Value::String(s)) => s.clone(),
                Some(other) => other.to_string(),
            };
            if description.contains('\0') {
                return None;
            }
            Some(json!({"uri":uri,"description":description}))
        })
        .collect()
}

pub(super) fn handle(invocation: Uuid, alias: &str) -> Uuid {
    Uuid::new_v5(&invocation, alias.as_bytes())
}

fn handles(
    plan: &Plan,
    key: &str,
    invocation: Uuid,
) -> Option<std::collections::BTreeMap<String, Uuid>> {
    let operations = plan.python_capabilities(key)?;
    Some(
        operations
            .keys()
            .map(|alias| (alias.to_string(), handle(invocation, alias)))
            .collect(),
    )
}

pub(super) fn payload(
    plan: &Plan,
    key: &str,
    data: &Value,
    files: &[Value],
    id: Uuid,
) -> Option<Program> {
    let handles = handles(plan, key, id)?;
    let (code, dataset, phase) = plan.python_program(key)?;
    let inputs = plan.python_inputs(key, data)?;
    let input = if dataset {
        inputs.into_iter()
            .map(|(name, value)| Some((name, super::execution_plan::data::plain(&value)?)))
            .collect::<Option<Map<_, _>>>()?
    } else {
        inputs
    };
    Some(Program {
        source: code.to_owned(), phase: phase.into(), input: Value::Object(input),
        files: files.to_vec(), handles, dataset,
    })
}

#[cfg(test)]
#[path = "tests/code_activity/mod.rs"]
mod tests;
