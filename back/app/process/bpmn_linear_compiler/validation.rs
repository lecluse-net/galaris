//! Pure validation for bounded, closed graphs. Reuse the BPMN compiler's
//! variable, actor, identity and topology checks without executing a node.
pub(in crate::app::process) mod authoring;
use super::*;
use serde_json::json;

fn element(ns: &str, name: &str) -> Element {
    Element {
        ns: ns.into(),
        name: name.into(),
        attrs: BTreeMap::new(),
        text: String::new(),
        called_namespace: None,
        items: vec![],
    }
}
fn text(name: &str, value: &Value) -> Element {
    let mut tag = element(GALARIS, name);
    tag.text = value.to_string();
    tag
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InputNode {
    id: String,
    kind: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    inputs: Vec<String>,
    #[serde(default)]
    outputs: Vec<String>,
    #[serde(default)]
    config: BTreeMap<String, Value>,
    #[serde(default)]
    x: f64,
    #[serde(default)]
    y: f64,
    diagram_width: Option<f64>,
    body: Option<Value>,
    exclusive_gateway: Option<Value>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InputFlow {
    loop_return: Option<LoopPause>,
    #[serde(default)]
    waypoints: Vec<Waypoint>,
    id: String,
    source: String,
    target: String,
    condition: Option<String>,
}
// scriptTask is shared with other languages. Only the canonical BPMN
// representation carries the discriminator, never the editable graph.
fn activity_config(kind: &str, mut config: Value) -> Option<Value> {
    if matches!(kind, "python" | "code" | "rest") {
        if config.get("activity_kind").is_some() {
            return None;
        }
        config["activity_kind"] = json!(kind);
    }
    Some(config)
}

// Older editors wrote an explicit null for an unassigned agent task or a
// code decision. Normalize only the editor's copy, never the launch input.
fn normalize_optional_actors(elements: &mut [Element]) -> Option<()> {
    for item in elements {
        if !item.is(BPMN, "task") && !item.is(BPMN, "exclusiveGateway") {
            continue;
        }
        let Some(config) = item.items.iter_mut()
            .find(|e| e.is(BPMN, "extensionElements"))
            .and_then(|e| e.items.iter_mut().find(|e| e.is(GALARIS, "config")))
            .filter(|e| e.text.contains("null"))
        else {
            continue;
        };
        let mut fields: BTreeMap<String, Value> = serde_json::from_str(&config.text).ok()?;
        if fields.get("actor").is_some_and(Value::is_null)
            && (item.name == "task" || fields.get("mode").is_some_and(|mode| mode == "code"))
        {
            fields.remove("actor");
            config.text = serde_json::to_string(&fields).ok()?;
        }
    }
    Some(())
}

fn graph(data: &Value) -> Option<Workflow> {
    let mut fields = data.as_object()?.clone();
    let nodes: Vec<InputNode> = serde_json::from_value(fields.remove("nodes")?).ok()?;
    let flows: Vec<InputFlow> = serde_json::from_value(fields.remove("flows")?).ok()?;
    if nodes.len() > 1024 || flows.len() > 2048 {
        return None;
    }
    let settings = workflow_settings(&text("workflow", &Value::Object(fields)))?;
    let mut elements = Vec::new();
    let mut positions = Vec::new();
    let mut names = HashSet::new();
    for node in nodes {
        if node.body.is_some() || !names.insert(node.id.clone()) {
            return None;
        }
        if let Some(gateway) = node.exclusive_gateway {
            let default = flows.iter().find(|f| f.source == node.id && f.condition.is_none())?;
            if !node.config.contains_key("case_when") || gateway != json!({"default_flow":default.id}) {
                return None;
            }
        }
        let mut item = element(
            BPMN,
            match node.kind.as_str() {
                "start" => "startEvent",
                "end" => "endEvent",
                "task" => "task",
                "tool_call" | "rest" => "serviceTask",
                "human_task" => "userTask",
                "python" | "code" => "scriptTask",
                "parallel" => "parallelGateway",
                "if" => "exclusiveGateway",
                "event_none" => "intermediateThrowEvent",
                _ => return None,
            },
        );
        item.attrs.insert("id".into(), node.id);
        item.attrs.insert("name".into(), node.title);
        let mut extensions = element(BPMN, "extensionElements");
        extensions.items.push(text(
            "variables",
            &json!({"inputs":node.inputs,"outputs":node.outputs}),
        ));
        extensions.items.push(text("config", &activity_config(&node.kind, json!(node.config))?));
        item.items.push(extensions);
        elements.push(item);
        if node.diagram_width.is_some_and(|width| width <= 0.0) {
            return None;
        }
        positions.push((node.x, node.y, node.diagram_width.filter(|w| *w != 160.0)));
    }
    let mut routes = BTreeMap::new();
    for flow in flows {
        if flow.waypoints.len() == 1 {
            return None;
        }
        routes.insert(flow.id.clone(), flow.waypoints);
        if !names.insert(flow.id.clone()) {
            return None;
        }
        let mut item = element(BPMN, "sequenceFlow");
        item.attrs.insert("id".into(), flow.id);
        item.attrs.insert("sourceRef".into(), flow.source);
        item.attrs.insert("targetRef".into(), flow.target);
        if let Some(pause) = flow.loop_return {
            let mut extension = element(BPMN, "extensionElements");
            extension.items.push(text("loopReturn", &json!(pause)));
            item.items.push(extension);
        }
        if let Some(condition) = flow.condition {
            let mut formula = element(BPMN, "conditionExpression");
            formula.text = condition;
            item.items.push(formula);
        }
        elements.push(item);
    }
    normalize_optional_actors(&mut elements)?;
    let mut result = scope(&elements, settings, None, None, &mut Scopes::default(), &BTreeMap::new())?;
    for (node, (x, y, width)) in result.nodes.iter_mut().zip(positions) {
        node.x = x;
        node.y = y;
        node.diagram_width = width;
    }
    for flow in &mut result.flows {
        flow.waypoints = routes.remove(&flow.id)?;
    }
    Some(result)
}

pub(in crate::app::process) fn validate(data: &Value) -> Option<Value> {
    let model = if !data["graph"].is_null() {
        if data["graph"].to_string().len() > 2_000_000 {
            return None;
        }
        if let Some(xml) = timer_cycle::write("preview", &data["graph"], None)
            .or_else(|| complex_error::write("preview", &data["graph"], None))
        {
            let graph = event_graph(&xml)?;
            return Some(json!({"valid":true,"diagnostics":[],"graph":graph}));
        }
        graph(&data["graph"])?
    } else {
        let xml = data["xml"].as_str()?;
        if let Some(id) = data["process_ref"].as_str() {
            let root = tree(xml)?;
            let mut processes = root.items.iter().filter(|e| e.is(BPMN, "process"));
            if processes.next()?.id()? != id || processes.next().is_some() {
                return None;
            }
        }
        if let Some(graph) = event_graph(xml) {
            return Some(json!({"valid":true,"diagnostics":[],"graph":graph}));
        }
        let mut root = prepared_root(xml)?;
        let process = root.items.iter_mut().find(|e| e.is(BPMN, "process"))?;
        normalize_optional_actors(&mut process.items)?;
        compile_root(root, false)?
    };
    // Registered calls require a separate access check on each target.
    // Neither target names nor their availability are exposed here.
    if model.nodes.iter().any(|node| {
        node.body.is_some()
            || node.repetition.is_some()
            || node.called_element.is_some()
            || node.global_task.is_some()
            || node.kind == "call"
    }) {
        return None;
    }
    let mut result = json!(model);
    let obj = result.as_object_mut()?;
    if model.token_semantics == "galaris" {
        obj.remove("token_semantics");
    }
    for key in ["actors", "variables"] {
        obj.entry(key).or_insert(json!([]));
    }
    for (node, source) in obj.get_mut("nodes")?.as_array_mut()?.iter_mut().zip(&model.nodes) {
        if let Some(width) = source.diagram_width {
            node["diagram_width"] = json!(width);
        }
        if node["config"].get("case_when").is_some() {
            let default = model.flows.iter().find(|f| node["id"] == f.source && f.condition.is_none())?;
            node["exclusive_gateway"] = json!({"default_flow":default.id});
        }
        let node = node.as_object_mut()?;
        for key in ["inputs", "outputs"] {
            node.entry(key).or_insert(json!([]));
        }
        node.insert("body".into(), Value::Null);
    }
    for (flow, source) in obj.get_mut("flows")?.as_array_mut()?.iter_mut().zip(&model.flows) {
        if !source.waypoints.is_empty() {
            flow["waypoints"] = json!(source.waypoints);
        }
        let flow = flow.as_object_mut()?;
        if flow.get("loop_return")? == false {
            flow.remove("loop_return");
        }
        flow.entry("condition").or_insert(Value::Null);
    }
    Some(json!({"valid":true,"diagnostics":[],"graph":result}))
}

mod replay;
pub(in crate::app::process) use replay::{simulation, simulation_settings};
