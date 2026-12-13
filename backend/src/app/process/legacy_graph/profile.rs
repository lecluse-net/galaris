//! Strict Python model_dump profile. Unknown execution fields must not be
//! ignored, especially conditions, boundary events, loops and end effects.
use super::{Current, Value};
use crate::app::process::{bpmn_linear_compiler::call_profile, execution_plan::scalar_reply};
use std::collections::{BTreeMap, BTreeSet};

pub(super) struct Profile<'a> {
    pub end: &'a str,
    pub flow: &'a str,
    pub outputs: Vec<&'a str>,
    pub writes: Vec<&'a str>,
}

fn fields(value: &Value, allowed: &[&str]) -> Option<()> {
    value
        .as_object()?
        .keys()
        .all(|k| allowed.contains(&k.as_str()))
        .then_some(())
}
fn array<'a>(v: &'a Value, k: &str) -> Option<&'a [Value]> {
    v.get(k)
        .map_or(Some(&[][..]), |v| v.as_array().map(Vec::as_slice))
}
fn id(value: &Value) -> Option<&str> {
    let name = value["id"].as_str()?;
    (name.len() <= 255
        && name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_.-".contains(&c)))
    .then_some(name)
}
pub(super) fn profile(row: &Current) -> Option<Profile<'_>> {
    let graph = &row.graph;
    fields(
        graph,
        &[
            "schema_version",
            "token_semantics",
            "nodes",
            "flows",
            "variables",
            "actors",
            "execution_agent_id",
            "io_specification",
        ],
    )?;
    if !row.context["values"]["results"].is_object()
        || !graph["io_specification"].is_null()
        || graph
            .get("token_semantics")
            .is_some_and(|v| !matches!(v.as_str(), Some("galaris" | "bpmn")))
        || graph["nodes"].as_array()?.len() != 3
        || graph["flows"].as_array()?.len() != 2
    {
        return None;
    }
    // Python resolve_assignments freezes the built-in actors even when
    // no node names a role. No custom execution assignment is supported.
    let mut actors = BTreeSet::new();
    for actor in array(graph, "actors")? {
        let role = actor["id"].as_str()?;
        if !actors.insert(role) {
            return None;
        }
        match role {
            "_launching_agent"
                if actor["kind"] == "agent"
                    && actor["agent_id"] == row.launcher_agent_id
                    && actor["user_id"].is_null() => {}
            "_agent_manager" | "_conversation_participant"
                if actor["kind"] == "human" && actor["agent_id"].is_null() => {}
            _ => return None,
        }
    }
    let vars = array(graph, "variables")?;
    if !call_profile::declarations(vars) {
        return None;
    }
    let mut declarations = BTreeMap::new();
    for var in vars {
        if !matches!(var["type"].as_str()?, "string" | "int" | "bool")
            || var.get("document_format").is_some()
        {
            return None;
        }
        declarations.insert(var["name"].as_str()?, var);
    }
    for values in [&row.data, &row.context["integration_baseline"]] {
        for (k, v) in values.as_object()? {
            scalar_reply(declarations.get(k.as_str())?, v, true)?;
        }
    }
    let mut ids = BTreeSet::new();
    let mut nodes = BTreeMap::new();
    for node in graph["nodes"].as_array()? {
        fields(
            node,
            &[
                "id",
                "kind",
                "title",
                "inputs",
                "outputs",
                "config",
                "x",
                "y",
                "diagram_width",
                "body",
            ],
        )?;
        let key = id(node)?;
        if !node["body"].is_null() || !ids.insert(key) {
            return None;
        }
        let kind = node["kind"].as_str()?;
        if nodes.insert(kind, node).is_some() {
            return None;
        }
        if kind == "rest" {
            let config = &node["config"];
            fields(
                config,
                &[
                    "service_code",
                    "request",
                    "external_output",
                    "external_output_typed",
                    "actor",
                ],
            )?;
            if config["service_code"].as_str()?.trim().is_empty()
                || !config["request"].is_object()
                || config.get("actor").is_some_and(|a| a != "_launching_agent")
            {
                return None;
            }
        } else if let Some(config) = node.get("config") {
            fields(config, &[])?;
        }
        for k in ["inputs", "outputs"] {
            let mut seen = BTreeSet::new();
            for entry in array(node, k)? {
                let name = entry.as_str()?;
                if !declarations.contains_key(name) || !seen.insert(name) {
                    return None;
                }
            }
        }
    }
    let start = id(nodes.get("start")?)?;
    let rest = id(nodes.get("rest")?)?;
    let end = id(nodes.get("end")?)?;
    if start != row.start_key || rest != row.node_key {
        return None;
    }
    let mut edges = BTreeMap::new();
    for link in graph["flows"].as_array()? {
        fields(
            link,
            &[
                "id",
                "source",
                "target",
                "condition",
                "waypoints",
                "loop_return",
            ],
        )?;
        let name = id(link)?;
        if !ids.insert(name)
            || !link["condition"].is_null()
            || !matches!(&link["loop_return"], Value::Null | Value::Bool(false))
            || edges
                .insert((link["source"].as_str()?, link["target"].as_str()?), name)
                .is_some()
        {
            return None;
        }
    }
    if row.context["incoming_flow"].as_str()? != *edges.get(&(start, rest))? {
        return None;
    }
    for key in ["body_path", "forks", "input_files", "output_files"] {
        if !array(&row.context, key)?.is_empty() {
            return None;
        }
    }
    if [
        "return_node",
        "scoped_outputs",
        "scoped_properties",
        "boundary_completion",
        "multi_instance_child",
        "loop",
        "propagating_error",
    ]
    .iter()
    .any(|key| row.context.get(*key).is_some())
    {
        return None;
    }
    let names = |kind: &str| {
        array(nodes.get(kind)?, "outputs")?
            .iter()
            .map(Value::as_str)
            .collect::<Option<Vec<_>>>()
    };
    Some(Profile {
        end,
        flow: *edges.get(&(rest, end))?,
        outputs: names("end")?,
        writes: names("rest")?,
    })
}
