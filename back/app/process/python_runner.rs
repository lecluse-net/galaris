//! Build the frozen code activity and its invocation-scoped handles.
use super::execution_plan::Plan;
use serde_json::{Map, Value, json};
use uuid::Uuid;

const LIMIT: usize = 2_000_000;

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
    // process-runner/supervisor.py rejects any larger handles object.
    if operations.len() > 16 {
        return None;
    }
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
) -> Option<Vec<u8>> {
    let handles = handles(plan, key, id)?;
    let (code, dataset, phase) = plan.python_program(key)?;
    let inputs = plan.python_inputs(key, data)?;
    let (source, values) = if dataset {
        let dataset: Map<String, Value> = inputs.into_iter()
            .map(|(name, value)| Some((name, super::execution_plan::data::plain(&value)?)))
            .collect::<Option<_>>()?;
        // Keep values in JSON. Only simple identifiers become local parameters.
        let mut parameters = String::from("dataset");
        let mut arguments = String::from("dataset");
        for name in dataset.keys().filter(|name| parameter(name)) {
            parameters.push_str(&format!(", {name}"));
            arguments.push_str(&format!(", dataset['{name}']"));
        }
        let body = code.replace('\n', "\n    ");
        let scope = if phase == "activity" { "    global output_files\n" } else { "" };
        let source = format!("def _galaris_activity({parameters}):\n{scope}    {body}\n\noutput = _galaris_activity({arguments})\n");
        let mut values = json!({"dataset":dataset});
        if phase == "activity" {
            values["input_files"] = json!(files);
            values["output_files"] = json!([]);
        }
        (source, values)
    } else {
        (
            code.to_owned(),
            json!({"input":inputs,"input_files":files,"output":{},"output_files":[]}),
        )
    };
    encode(phase, &source, &values, &json!(handles))
}

pub(super) fn encode(phase:&str,source:&str,values:&Value,handles:&Value)->Option<Vec<u8>> {
    if source.chars().count() > 200_000 { return None; }
    let bytes = serde_json::to_vec(&json!({
        "phase":phase, "source":source, "values":values, "handles":handles
    })).ok()?;
    (bytes.len() <= LIMIT).then_some(bytes)
}

pub(super) fn reply_bytes(reply: &Value) -> Option<Vec<u8>> {
    let bytes = serde_json::to_vec(reply).ok()?;
    if bytes.len() <= LIMIT {
        return Some(bytes);
    }
    // Never represent an already executed operation as a rejection.
    let notice = "The service reply exceeds the runner message size";
    let envelope = if reply["status"] == "completed" {
        json!({"status":"completed","output":{"completed":true,"output_unavailable":notice}})
    } else {
        json!({"status":"rejected","error":notice})
    };
    serde_json::to_vec(&envelope).ok()
}

fn parameter(name: &str) -> bool {
    name.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        && !matches!(name, "dataset" | "input_files" | "output_files" | "call_service"
            | "False" | "None" | "True" | "and" | "as" | "assert" | "async" | "await"
            | "break" | "class" | "continue" | "def" | "del" | "elif" | "else" | "except"
            | "finally" | "for" | "from" | "global" | "if" | "import" | "in" | "is"
            | "lambda" | "nonlocal" | "not" | "or" | "pass" | "raise" | "return"
            | "try" | "while" | "with" | "yield")
}

#[cfg(test)]
#[path = "tests/python_runner/mod.rs"]
mod tests;
