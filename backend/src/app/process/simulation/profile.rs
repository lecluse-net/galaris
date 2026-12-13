//! The editor's graph can include simulated activities which the native
//! execution profile cannot dispatch. Only the replay engine sees this data.
use super::{ApiError, Value, invalid, json, list, validation};
use crate::app::process::{bpmn_linear_compiler::call_profile, collaborations};
use std::collections::{HashMap, HashSet};

fn bounded(value: &Value, max: usize) -> bool {
    value
        .as_str()
        .is_some_and(|s| (1..=max).contains(&s.chars().count()))
}

pub(super) fn request(body: &Value) -> Option<()> {
    let fields = body.as_object()?;
    if fields.keys().any(|k| {
        !matches!(
            k.as_str(),
            "graph"
                | "xml"
                | "process_ref"
                | "imports"
                | "location"
                | "definition"
                | "input"
                | "responses"
                | "expected"
                | "events"
                | "expected_error"
                | "start_event_id"
        )
    }) || body["graph"].is_null() == body["xml"].is_null()
        || (!body["graph"].is_null()
            && (!body["process_ref"].is_null() || !body["imports"].is_null()))
        || (!body["location"].is_null() && body["imports"].is_null())
        || (!body["imports"].is_null() && !body["imports"].as_object()?.is_empty())
    {
        return None;
    }
    let context = &body["definition"];
    if !context.is_null()
        && (context.as_object()?.len() != 2
            || !bounded(&context["code"], 255)
            || context["revision"].as_i64()? < 1)
    {
        return None;
    }
    for (field, limit) in [
        ("process_ref", 2048),
        ("location", 2048),
        ("expected_error", 100),
        ("start_event_id", 255),
    ] {
        if !body[field].is_null() && !bounded(&body[field], limit) {
            return None;
        }
    }
    for field in ["input", "responses", "expected", "events"] {
        if let Some(value) = fields.get(field) {
            if field == "expected" && value.is_null() {
                continue;
            }
            if value.as_object()?.len() > 500 {
                return None;
            }
        }
    }
    if body["responses"]
        .as_object()
        .is_some_and(|m| m.values().any(|v| !v.is_object()))
    {
        return None;
    }
    for event in body["events"]
        .as_object()
        .into_iter()
        .flat_map(|m| m.values())
    {
        if event
            .as_object()?
            .keys()
            .any(|key| !matches!(key.as_str(), "kind" | "boundary_id"))
            || !matches!(
                event["kind"].as_str()?,
                "service_refused" | "rest_denied" | "human_timeout" | "missing_output"
            )
            || (!event["boundary_id"].is_null() && !bounded(&event["boundary_id"], 255))
        {
            return None;
        }
    }
    Some(())
}

pub(super) async fn prepare(body: &mut Value) -> Result<Value, ApiError> {
    let graph = body["graph"].take();
    let xml = body["xml"].take();
    let selection = body["process_ref"].take();
    if let Some(xml) = xml.as_str() {
        if !body["imports"].is_null() && body["imports"].as_object().is_none_or(|m| !m.is_empty()) {
            return Err(invalid());
        }
        collaborations::validate_xml(xml, None).await?;
    }
    tokio::task::spawn_blocking(move || {
        if graph.is_null() {
            let mut model = validation::simulation(xml.as_str()?)?;
            if model["declared_executable"] == false
                || !selection.is_null() && selection != model["process_ref"]
            {
                return None;
            }
            return Some(model["graph"].take());
        }
        let mut args = json!({"graph":graph});
        if let Some(mut compiled) = validation::validate(&args) {
            return Some(compiled["graph"].take());
        }
        replay_profile(args["graph"].take())
    })
    .await
    .map_err(|_| ApiError::internal())?
    .ok_or_else(invalid)
}

fn replay_profile(mut graph: Value) -> Option<Value> {
    if graph["schema_version"] != "galaris.bpmn/v2"
        || graph.to_string().len() > 2_000_000
        || graph["nodes"].as_array()?.len() > 1024
        || graph["flows"].as_array()?.len() > 2048
    {
        return None;
    }
    validation::simulation_settings(&graph)?;
    let vars = graph
        .get("variables")
        .map_or(Some(&[][..]), |v| v.as_array().map(Vec::as_slice))?;
    if !call_profile::declarations(vars) {
        return None;
    }
    let names: HashSet<_> = vars
        .iter()
        .map(|v| v["name"].as_str().unwrap_or_default())
        .collect();
    let mut ids = HashSet::new();
    let mut nodes = HashMap::new();
    let mut starts = Vec::new();
    let mut ends = 0;
    let mut specific = false;
    for node in list(&graph["nodes"]) {
        let key = node["id"].as_str()?;
        let kind = node["kind"].as_str()?;
        if !validation::authoring::valid_code(key)
            || !ids.insert(key)
            || node.as_object()?.keys().any(|k| {
                !matches!(
                    k.as_str(),
                    "id" | "kind"
                        | "title"
                        | "config"
                        | "x"
                        | "y"
                        | "inputs"
                        | "outputs"
                        | "body"
                        | "cancel_activity"
                )
            })
            || !node["body"].is_null()
            || node.get("title").is_some_and(|v| !v.is_string())
            || node.get("config").is_some_and(|v| !v.is_object())
            || node.get("cancel_activity").is_some_and(|v| !v.is_boolean())
            || ["x", "y"]
                .iter()
                .any(|k| node.get(*k).is_some_and(|v| !v.is_number()))
        {
            return None;
        }
        for field in ["inputs", "outputs"] {
            let mut selected = HashSet::new();
            if let Some(ports) = node.get(field) {
                for port in ports.as_array()? {
                    if !names.contains(port.as_str()?) || !selected.insert(port.as_str()?) {
                        return None;
                    }
                }
            }
        }
        let config = &node["config"];
        let required = |field: &str| config[field].as_str().is_some_and(|s| !s.trim().is_empty());
        match kind {
            "start" if list(&node["outputs"]).is_empty() => starts.push(key),
            "end" if list(&node["inputs"]).is_empty() => ends += 1,
            "if" if list(&node["outputs"]).is_empty() => match config["mode"].as_str() {
                Some("code") if required("code") => specific = true,
                Some("ai" | "human") => (),
                None if config["mode"].is_null() => (),
                _ => return None,
            },
            "task" if required("prompt") => (),
            "human_task" if required("prompt") => specific = true,
            "tool_call" if required("tool") => specific = true,
            "rest" if required("service_code") => specific = true,
            "code" | "python" if required("code") => specific = true,
            "program" if required("program_uri") => specific = true,
            "call" if required("process_code") => specific = true,
            "timer" | "timer_boundary" | "error_boundary" => specific = true,
            "event_none" | "parallel"
                if list(&node["outputs"]).is_empty() && list(&node["inputs"]).is_empty() =>
            {
                ()
            }
            _ => return None,
        }
        nodes.insert(key, kind);
    }
    if ends == 0 || starts.is_empty() {
        return None;
    }
    let mut outgoing: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut incoming = HashMap::new();
    let mut defaults = HashSet::new();
    let mut pairs = HashSet::new();
    for flow in list(&graph["flows"]) {
        let id = flow["id"].as_str()?;
        let from = flow["source"].as_str()?;
        let to = flow["target"].as_str()?;
        let source = *nodes.get(from)?;
        let target = *nodes.get(to)?;
        if !validation::authoring::valid_code(id)
            || !ids.insert(id)
            || from == to
            || !pairs.insert((from, to))
            || source == "end"
            || target == "start"
            || flow
                .as_object()?
                .keys()
                .any(|k| !matches!(k.as_str(), "id" | "source" | "target" | "condition"))
        {
            return None;
        }
        if !flow["condition"].is_null() {
            if source != "if" || !super::condition_valid(flow["condition"].as_str()?) {
                return None;
            }
            specific = true;
        } else if source == "if" && !defaults.insert(from) {
            return None;
        }
        if target.ends_with("_boundary")
            && !matches!(
                source,
                "task"
                    | "human_task"
                    | "rest"
                    | "tool_call"
                    | "code"
                    | "python"
                    | "program"
                    | "call"
            )
        {
            return None;
        }
        outgoing.entry(from).or_default().push(to);
        *incoming.entry(to).or_insert(0usize) += 1;
    }
    if !specific {
        return None;
    }
    for (&id, &kind) in &nodes {
        let degree = outgoing.get(id).map_or(0, Vec::len);
        if kind != "end" && degree == 0
            || kind == "if" && (degree < 2 || !defaults.contains(id))
            || kind.ends_with("_boundary") && incoming.get(id) != Some(&1)
        {
            return None;
        }
    }
    let mut reached = HashSet::new();
    while let Some(node) = starts.pop() {
        if reached.insert(node)
            && let Some(next) = outgoing.get(node)
        {
            starts.extend(next);
        }
    }
    if reached.len() != nodes.len() {
        return None;
    }
    for node in graph["nodes"].as_array_mut()? {
        for field in ["inputs", "outputs"] {
            if node[field].is_null() {
                node[field] = json!([]);
            }
        }
    }
    Some(graph)
}
