//! Compile stored workflows for effect-free replay only. A simulated decision
//! comes from a fixture, so the activity implementation is never executable.
use super::*;

pub(in crate::app::process) fn simulation_settings(graph: &Value) -> Option<()> {
    let fields = graph
        .as_object()?
        .iter()
        .filter(|(k, _)| !matches!(k.as_str(), "nodes" | "flows" | "variables"))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let settings = workflow_settings(&text("workflow", &Value::Object(fields)))?;
    actors::validated(&settings.actors, None)?;
    settings.typed().then_some(())
}

pub(in crate::app::process) fn simulation(xml: &str) -> Option<Value> {
    let mut root = prepared_root(xml)?;
    let mut processes = root.items.iter_mut().filter(|e| e.is(BPMN, "process"));
    let process = processes.next()?;
    if processes.next().is_some() {
        return None;
    }
    let id = process.id()?.to_owned();
    let declared = process
        .attr("isExecutable")
        .map(|v| matches!(trim_legacy(v), "true" | "1"));
    let mut conditions = BTreeMap::new();
    let mut decisions = BTreeMap::new();
    for item in &mut process.items {
        if item.is(BPMN, "sequenceFlow") {
            let key = item.id()?.to_owned();
            if let [condition] = item.items.as_mut_slice()
                && condition.is(BPMN, "conditionExpression")
                && !admits_condition(&condition.text)
            {
                if !crate::app::process::simulation::condition_valid(&condition.text) {
                    return None;
                }
                // The topology checker only distinguishes conditional from
                // unconditional edges. Retain the checked expression for replay.
                conditions.insert(
                    key,
                    std::mem::replace(&mut condition.text, "decision".into()),
                );
            }
        } else if item.is(BPMN, "exclusiveGateway") {
            let key = item.id()?.to_owned();
            if let Some(config) = item
                .items
                .iter_mut()
                .find(|e| e.is(BPMN, "extensionElements"))
                .and_then(|e| e.items.iter_mut().find(|e| e.is(GALARIS, "config")))
            {
                let raw: Value = serde_json::from_str(&config.text).ok()?;
                if raw["mode"] == "code"
                    && raw["code"].as_str().is_some_and(|s| !s.trim().is_empty())
                {
                    decisions.insert(key, raw);
                    config.text = "{}".into();
                }
            }
        }
    }
    let model = compile_root(root, false)?;
    let mut graph = json!(model);
    for flow in graph["flows"].as_array_mut()? {
        if let Some(condition) = conditions.remove(flow["id"].as_str()?) {
            flow["condition"] = Value::String(condition);
        }
    }
    for node in graph["nodes"].as_array_mut()? {
        if let Some(config) = decisions.remove(node["id"].as_str()?) {
            node["config"] = config;
        }
    }
    Some(json!({"graph":graph,"declared_executable":declared,"process_ref":id}))
}
