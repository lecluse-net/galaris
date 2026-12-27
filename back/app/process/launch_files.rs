//! Source references never act as grants. Freeze the caller's selection, then
//! give each slot a new run-owned identity before computing input provenance.
use serde_json::{Map, Value, json};
use uuid::Uuid;

pub(super) fn requests(raw: &[Value], inputs: &Map<String, Value>) -> Option<Vec<Value>> {
    let mut selected = Vec::new();
    for file in raw {
        let uri = file["uri"]
            .as_str()
            .or_else(|| file["path"].as_str())?
            .trim();
        if uri.is_empty()
            || uri.contains('\0')
            || !(file["description"].is_null() || file["description"].is_string())
            || !(file["slot"].is_null() || file["slot"].is_string())
        {
            return None;
        }
        selected.push(
            json!({"uri":uri,"description":file["description"].as_str().unwrap_or_default(),
            "slot":file["slot"]}),
        );
    }
    for (name, value) in inputs {
        if value["type"] != "File" || value["value"].is_null() {
            continue;
        }
        let uri = value["value"].as_str()?.trim();
        if uri.is_empty() || uri.contains('\0') {
            return None;
        }
        if !selected.iter().any(|entry| entry["uri"] == uri) {
            selected.push(json!({"uri":uri,"slot":name,"description":""}));
        }
    }
    Some(selected)
}

pub(super) fn bind(run: Uuid, origin: &mut Value, input: &mut Map<String, Value>) {
    if origin["native_import"] != true {
        return;
    }
    let Some(files) = origin["files"].as_array_mut() else {
        return;
    };
    for file in files.iter_mut() {
        let id = Uuid::new_v4();
        file["attachment_id"] = json!(id);
        file["attachment_uri"] = json!(format!("galaris://processes/runs/{run}/attachments/{id}"));
    }
    for (name, field) in input {
        if field["type"] != "File" {
            continue;
        }
        let Some(uri) = field["value"].as_str() else {
            continue;
        };
        if let Some(file) = files
            .iter()
            .filter(|f| f["uri"] == uri.trim())
            .max_by_key(|f| f["slot"].as_str() == Some(name.as_str()))
        {
            field["value"] = file["attachment_uri"].clone();
        }
    }
}

pub(super) fn original(snapshot: &Value, mut input: Map<String, Value>) -> Map<String, Value> {
    if snapshot["native_import"] == true
        && let Some(files) = snapshot["files"].as_array()
    {
        for field in input.values_mut().filter(|value| value["type"] == "File") {
            if let Some(file) = files.iter().find(|f| f["attachment_uri"] == field["value"]) {
                field["value"] = file["uri"].clone();
            }
        }
    }
    input
}
