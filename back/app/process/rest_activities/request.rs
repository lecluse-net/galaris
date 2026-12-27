//! Rebuild a request from the frozen activity ports before sending it.
use super::{Activity, Value};
use crate::app::process::{
    bpmn_linear_compiler::call_profile,
    execution_plan::data::plain,
    simulation::expressions::{Projection, valid_template},
};
use serde_json::Map;

type Ports = Map<String, Value>;

pub(super) fn valid(task: &Value) -> bool {
    let c = &task["config"];
    valid_template(&c["request"]) && c.get("input_mapping").is_none_or(valid_template)
}

pub(in crate::app::process) fn select(task: &Value, data: &Ports) -> Option<Ports> {
    let mut ports = Ports::new();
    if let Some(inputs) = task.get("inputs") {
        for name in inputs.as_array()? {
            let name = name.as_str()?;
            ports.insert(name.to_owned(), data.get(name)?.clone());
        }
    }
    Some(ports)
}

pub(in crate::app::process) fn build(task: &Value, ports: &Ports) -> Option<Value> {
    let mut inputs = Ports::new();
    for (name, item) in ports {
        if !call_profile::envelope(item) {
            return None;
        }
        inputs.insert(name.clone(), plain(item)?);
    }
    let request = Projection::Input(&Value::Object(inputs)).resolve(&task["config"]["request"])?;
    request.as_object()?;
    Some(request)
}

pub(in crate::app::process) fn intent(task: &Value, data: &Ports) -> Option<(Ports, Value)> {
    let mut ports = select(task, data)?;
    if let Some(template) = task["config"].get("input_mapping") {
        let mapped = Projection::Data(&Value::Object(ports)).resolve(template)?;
        let Value::Object(selected) = mapped else {
            return None;
        };
        ports = selected;
    }
    let request = build(task, &ports)?;
    Some((ports, request))
}

pub(super) fn matches(row: &Activity, node: &Value) -> bool {
    if node["config"]["preprocess"].is_string() {
        return super::scheduled::scheduled(row)
            && row.context["rest_inputs"] == row.input
            && row
                .input
                .as_object()
                .and_then(|ports| build(node, ports))
                .as_ref()
                == row.receipt.get("request");
    }
    let Some(data) = row.context["integration_baseline"].as_object() else {
        return false;
    };
    let Some((ports, request)) = intent(node, data) else {
        return false;
    };
    row.input.as_object() == Some(&ports) && row.receipt["request"] == request
}
