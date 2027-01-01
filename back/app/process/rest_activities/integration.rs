//! Resolve typed outputs against the provider receipt and integrate each write once.
use super::{Activity, Value};
use crate::app::process::{
    mcp::preparation::collection::normalize,
    simulation::expressions::{Projection, valid_template},
};
use serde_json::Map;
#[cfg(test)]
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

type Patch = Map<String, Value>;

struct Mapping<'a> {
    registry: BTreeMap<&'a str, &'a Value>,
    outputs: BTreeSet<&'a str>,
    template: Option<&'a Value>,
    typed: bool,
}

fn mapping<'a>(graph: &'a Value, node: &'a Value) -> Option<Mapping<'a>> {
    let config = &node["config"];
    if node["kind"] != "rest" {
        return None;
    }
    let typed = config
        .get("external_output_typed")
        .map_or(Some(false), Value::as_bool)?;
    let template = config.get("external_output");
    let mut registry = BTreeMap::new();
    if let Some(variables) = graph.get("variables") {
        for var in variables.as_array()? {
            let name = var["name"].as_str()?;
            if !var["nullable"].is_boolean() || registry.insert(name, var).is_some() {
                return None;
            }
        }
    }
    let mut outputs = BTreeSet::new();
    if let Some(names) = node.get("outputs") {
        for value in names.as_array()? {
            let name = value.as_str()?;
            registry.get(name)?;
            outputs.insert(name);
        }
    }
    if let Some(template) = template {
        let fields = template.as_object()?;
        if !valid_template(template) {
            return None;
        }
        if !(fields.len() == 1 && template["$expr"].is_string())
            && fields.keys().any(|key| !outputs.contains(key.as_str()))
        {
            return None;
        }
    }
    Some(Mapping {
        registry,
        outputs,
        template,
        typed,
    })
}

fn valid_data(registry: &BTreeMap<&str, &Value>, data: &Patch) -> bool {
    data.iter().all(|(name, item)| {
        registry
            .get(name.as_str())
            .is_some_and(|d| normalize(d, item, true).is_some())
    })
}

pub(super) fn supported(row: &Activity, node: &Value) -> bool {
    let Some(map) = mapping(row.graph(), node) else {
        return false;
    };
    row.context["integration_baseline"].is_object()
        && row
            .data
            .as_object()
            .is_some_and(|d| valid_data(&map.registry, d))
        && row.state.get("data_writers").is_none_or(Value::is_object)
        && ["integrations", "integration_results"]
            .iter()
            .all(|key| row.state.get(*key).is_none_or(Value::is_object))
}

fn map_response(map: &Mapping<'_>, response: &Value) -> Option<Patch> {
    let mut patch = Patch::new();
    let Some(template) = map.template else {
        return Some(patch);
    };
    let Value::Object(fields) = Projection::Result(response).resolve(template)? else {
        return None;
    };
    for (name, raw) in fields {
        if !map.outputs.contains(name.as_str()) {
            return None;
        }
        let declared = map.registry.get(name.as_str())?;
        patch.insert(name, normalize(declared, &raw, map.typed)?);
    }
    Some(patch)
}

pub(super) fn returned(graph: &Value, node: &Value, output: &Value) -> Result<Patch, &'static str> {
    let Some(status) = output["status_code"].as_u64() else {
        return Err("invalid_rest_receipt");
    };
    if status >= 400 {
        return Err("rest_http_error");
    }
    if !output["headers"].is_object() || output.get("body").is_none() {
        return Err("invalid_rest_receipt");
    }
    let map = mapping(graph, node).ok_or("invalid_rest_mapping")?;
    map_response(&map, output).ok_or("node_failed")
}

#[cfg(test)]
include!("../tests/rest_activities/integration/cases.rs");
