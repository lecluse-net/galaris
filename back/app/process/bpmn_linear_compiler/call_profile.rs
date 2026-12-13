//! Read a typed interface with the same structural checks as the editor.
//! This projection must never be used for execution or serialization.
use super::*;
mod variables;
pub(in crate::app::process) use variables::{declarations, envelope};

fn interface(xml: &str) -> Option<(Workflow, Vec<Value>)> {
    let mut root = prepared_root(xml)?;
    let selected = root.attr("galaris:processRef").map(str::to_owned);
    let process = root.items.iter_mut().find(|e| {
        e.is(BPMN, "process")
            && selected
                .as_ref()
                .is_none_or(|id| e.id() == Some(id.as_str()))
    })?;
    if matches!(
        process.attr("isExecutable").map(trim_legacy),
        Some("false" | "0")
    ) {
        return None;
    }
    let extension = process
        .items
        .iter_mut()
        .find(|e| e.is(BPMN, "extensionElements"))?;
    let workflow = extension
        .items
        .iter_mut()
        .find(|e| e.is(GALARIS, "workflow"))?;
    let mut settings: Value = serde_json::from_str(&workflow.text).ok()?;
    if settings["schema_version"] != "galaris.bpmn/v2" {
        return None;
    }
    let vars = match settings.get("variables") {
        Some(value) => value.as_array()?.clone(),
        None => vec![],
    };
    if !declarations(&vars) {
        return None;
    }
    // The closed graph compiler only needs names and primitive types to
    // check selections. Keep reference types opaque to its scalar checks.
    let mut structural = vars.clone();
    for item in &mut structural {
        let map = item.as_object_mut()?;
        map.remove("document_format");
        map.remove("mime_type");
        map.remove("default");
        if !matches!(
            item["type"].as_str()?,
            "int" | "float" | "string" | "bool" | "datetime" | "object" | "array"
        ) {
            item["type"] = Value::String("object".into());
        }
    }
    settings["variables"] = Value::Array(structural);
    workflow.text = settings.to_string();
    let graph = compile_root(root, false)?;
    Some((graph, vars))
}

pub(in crate::app::process) fn inputs(xml: &str) -> Option<(String, Vec<String>, Vec<Value>)> {
    let (graph, vars) = interface(xml)?;
    let start = graph.nodes.into_iter().find(|node| node.kind == "start")?;
    Some((start.id, start.selections.inputs, vars))
}

pub(in crate::app::process) fn outputs(xml: &str) -> Option<Vec<Value>> {
    let (graph, mut vars) = interface(xml)?;
    let outputs: HashSet<&str> = graph
        .nodes
        .iter()
        .filter(|n| n.kind == "end")
        .flat_map(|node| node.selections.outputs.iter().map(String::as_str))
        .collect();
    vars.retain(|v| v["name"].as_str().is_some_and(|s| outputs.contains(s)));
    Some(vars)
}
