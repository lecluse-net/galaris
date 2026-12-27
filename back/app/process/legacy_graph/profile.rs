//! Strict Python model_dump profile. Unknown execution fields must not be
//! ignored, especially conditions, boundary events, loops and end effects.
use super::{Current, Value};
use crate::app::process::{
    bpmn_linear_compiler::call_profile, mcp::preparation::collection::normalize,
};
use std::collections::{BTreeMap, BTreeSet};

pub(super) struct Profile<'a> {
    pub next: Option<&'a Value>,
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
    (name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_.-".contains(&c)))
    .then_some(name)
}
pub(in crate::app::process) fn executor(graph: &Value, node: &Value, launcher: i32) -> Option<i32> {
    let role = node["config"]["actor"].as_str();
    if role == Some("_launching_agent") {
        return Some(launcher);
    }
    let defined = if let Some(role) = role {
        let actor = graph["actors"]
            .as_array()?
            .iter()
            .find(|a| a["id"] == role)?;
        if actor["kind"] != "agent" || !actor["user_id"].is_null() {
            return None;
        }
        actor["agent_id"].as_i64()
    } else {
        None
    };
    let id = defined
        .or_else(|| graph["execution_agent_id"].as_i64())
        .unwrap_or(i64::from(launcher));
    i32::try_from(id).ok().filter(|id| *id > 0)
}

fn frozen_outputs<'a>(graph: &'a Value, end: &'a Value) -> Option<Vec<&'a str>> {
    if graph["io_specification"].is_null() {
        return array(end, "outputs")?.iter().map(Value::as_str).collect();
    }
    graph["io_specification"]["outputs"]
        .as_array()?
        .iter()
        .map(|field| field.as_str().or_else(|| field["name"].as_str()))
        .collect()
}

pub(super) fn profile<'a>(row: &'a Current) -> Option<Profile<'a>> {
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
        || graph
            .get("token_semantics")
            .is_some_and(|v| !matches!(v.as_str(), Some("galaris" | "bpmn")))
    {
        return None;
    }
    // Python resolve_assignments freezes the built-in actors even when
    // no node names a role. Custom roles retain their frozen identity.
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
            "_agent_manager" | "_conversation_participant" | "_launching_agent" => return None,
            _ if actor["kind"] == "agent" && actor["user_id"].is_null() => (),
            _ if actor["kind"] == "human" && actor["agent_id"].is_null() => (),
            _ => return None,
        }
    }
    let vars = array(graph, "variables")?;
    if !call_profile::declarations(vars) {
        return None;
    }
    let mut declarations = BTreeMap::new();
    for var in vars {
        declarations.insert(var["name"].as_str()?, var);
    }
    for values in [&row.data, &row.context["integration_baseline"]] {
        for (k, v) in values.as_object()? {
            normalize(declarations.get(k.as_str())?, v, true)?;
        }
    }
    let mut ids = BTreeSet::new();
    let path = crate::app::process::scheduled_run_router::retry::linear_path(graph)?;
    let first = *path.first()?;
    let last = *path.last()?;
    let offset = match &row.resume_key {
        Some(key) => path.iter().position(|node| node["id"] == *key)?,
        None => 0,
    };
    let index = offset + row.prior.len();
    let activity = *path.get(index)?;
    let successor = *path.get(index + 1)?;
    if first["kind"] != "start"
        || last["kind"] != "end"
        || activity["kind"] != "rest"
        || path[offset..index]
            .iter()
            .zip(&row.prior)
            .any(|(node, key)| node["id"] != *key)
        || if row.work_tail {
            crate::app::process::execution_plan::Plan::mixed(graph).is_none()
        } else {
            path[offset.max(1)..path.len() - 1]
                .iter()
                .any(|node| node["kind"] != "rest")
        }
    {
        return None;
    }
    for &node in std::iter::once(&first).chain(&path[offset.max(1)..]) {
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
                "diagram_height",
                "body",
            ],
        )?;
        let key = id(node)?;
        if !node["body"].is_null() || !ids.insert(key) {
            return None;
        }
        let kind = node["kind"].as_str()?;
        if kind == "rest" {
            rest_config(node)?;
            executor(graph, node, row.launcher_agent_id)?;
        } else if row.work_tail && kind == "task" {
            // The scheduler validated the task assignment and prompt above.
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
    let rest = id(activity)?;
    let end = id(last)?;
    if rest != row.node_key {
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
    if let Some(previous) = row.prior.last()
        && row.context["incoming_flow"].as_str()? != *edges.get(&(previous.as_str(), rest))?
    {
        return None;
    }
    for key in ["body_path", "forks"] {
        if !array(&row.context, key)?.is_empty() {
            return None;
        }
    }
    if [
        "return_node",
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
    // Empty local metadata is common in older receipts. Only an actual
    // pending scope needs its original token and completion semantics.
    if ["scoped_outputs", "scoped_properties"].iter().any(|key| {
        let value = &row.context[*key];
        !value.is_null()
            && !value.as_object().is_some_and(|v| v.is_empty())
            && !value.as_array().is_some_and(|v| v.is_empty())
    }) {
        return None;
    }
    let names = |values: &'a [Value]| values.iter().map(Value::as_str).collect::<Option<Vec<_>>>();
    Some(Profile {
        next: (successor["kind"] != "end").then_some(successor),
        end,
        flow: *edges.get(&(rest, id(successor)?))?,
        outputs: if successor["kind"] != "end" {
            names(array(successor, "inputs")?)?
        } else {
            frozen_outputs(graph, successor)?
        },
        writes: names(array(activity, "outputs")?)?,
    })
}

pub(in crate::app::process) fn rest_config(node: &Value) -> Option<()> {
    let config = &node["config"];
    fields(
        config,
        &[
            "service_code",
            "request",
            "external_output",
            "external_output_typed",
            "input_mapping",
            "prompt",
            "prompt_media_type",
            "dataset_code",
            "code",
            "actor",
        ],
    )?;
    if config["service_code"].as_str()?.trim().is_empty()
        || !config["request"].is_object()
        || config
            .get("actor")
            .is_some_and(|a| !a.is_null() && !a.is_string())
    {
        return None;
    }

    Some(())
}
