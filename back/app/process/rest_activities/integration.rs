//! Resolve typed outputs against the provider receipt and integrate each write once.
use super::{Activity, Value};
use crate::app::process::{
    decisions,
    mcp::preparation::collection::normalize,
    simulation::expressions::{Projection, valid_template},
};
use serde::Serialize;
use serde_json::{Map, json};
use sha2::{Digest, Sha256};
use sqlx::PgConnection;
use std::collections::{BTreeMap, BTreeSet};

type Patch = Map<String, Value>;

#[derive(Debug, PartialEq)]
pub(super) enum ResultKind {
    Apply(Patch, String),
    AlreadyApplied(Patch),
    Failed(&'static str),
    Unsupported,
}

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

pub(in crate::app::process) fn valid_path(graph: &Value, tasks: &[&Value]) -> bool {
    !tasks.is_empty()
        && tasks.iter().all(|task| {
            crate::app::process::legacy_graph::rest_config(task).is_some()
                && mapping(graph, task).is_some()
                && super::request::valid(task)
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

// Python uses UTF-8 compact JSON with sorted keys for the command receipt.
fn digest(patch: &Patch) -> String {
    #[derive(Serialize)]
    struct Payload<'a> {
        changes: BTreeMap<&'a str, BTreeMap<&'a str, &'a Value>>,
        files: [(); 0],
        files_mode: &'static str,
        remove: [(); 0],
    }
    let changes = patch
        .iter()
        .map(|(name, v)| {
            (
                name.as_str(),
                BTreeMap::from([("type", &v["type"]), ("value", &v["value"])]),
            )
        })
        .collect();
    let payload = Payload {
        changes,
        files: [],
        files_mode: "append",
        remove: [],
    };
    hex::encode(Sha256::digest(
        serde_json::to_vec(&payload).expect("scalar JSON is serializable"),
    ))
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

pub(super) fn project(row: &Activity, node: &Value) -> ResultKind {
    use ResultKind::*;
    let Some(mapping) = mapping(row.graph(), node) else {
        return Unsupported;
    };
    if !supported(row, node) {
        return Unsupported;
    }
    let patch = if row.status == "completed" {
        let Some(patch) = row.receipt.as_object() else {
            return Unsupported;
        };
        if !valid_data(&mapping.registry, patch)
            || !patch.keys().all(|k| mapping.outputs.contains(k.as_str()))
        {
            return Unsupported;
        }
        patch.clone()
    } else {
        let output = &row.receipt["output"];
        let Some(status) = output["status_code"]
            .as_u64()
            .filter(|s| (100..=999).contains(s))
        else {
            return Unsupported;
        };
        if status >= 400 {
            return Failed("rest_http_error");
        }
        if !output["headers"].is_object() || output.get("body").is_none() {
            return Unsupported;
        }
        let Some(patch) = map_response(&mapping, output) else {
            return Failed("node_failed");
        };
        patch
    };
    let command = format!("activity:{}", row.node);
    let hash = digest(&patch);
    if let Some(existing) = row.state["integrations"].get(&command) {
        return if existing == hash.as_str() {
            AlreadyApplied(patch)
        } else {
            Failed("node_failed")
        };
    }
    let baseline = &row.context["integration_baseline"];
    let mut merged = row.data.as_object().unwrap().clone();
    for (name, value) in &patch {
        if row.data.get(name) != baseline.get(name) && row.data.get(name) != Some(value) {
            return Failed("node_failed");
        }
        merged.insert(name.clone(), value.clone());
    }
    if !valid_data(&mapping.registry, &merged) {
        return Failed("node_failed");
    }
    Apply(patch, hash)
}

pub(super) async fn apply(
    db: &mut PgConnection,
    row: &Activity,
    patch: &Patch,
    digest: Option<&str>,
) -> Result<(), sqlx::Error> {
    if let Some(hash) = digest {
        decisions::apply(db, row.run, row.node, &row.data, patch).await?;
        let command = format!("activity:{}", row.node);
        sqlx::query("UPDATE public.process_runs SET execution_state=execution_state||jsonb_build_object(
            'integrations',coalesce(execution_state->'integrations','{}')||jsonb_build_object($2::text,$3::text),
            'integration_results',coalesce(execution_state->'integration_results','{}')||jsonb_build_object($2::text,jsonb_build_object('revision',data_revision)))
            WHERE id=$1").bind(row.run).bind(command).bind(hash).execute(&mut *db).await?;
    }
    if row.status == "returned" {
        sqlx::query("UPDATE public.process_node_attempts SET status='completed',receipt=$2,finished_at=clock_timestamp()
            WHERE id=$1").bind(row.attempt).bind(json!(patch)).execute(db).await?;
    }
    Ok(())
}

#[test]
fn rest_mappings_accept_large_structured_values_and_full_expressions() {
    use super::request;
    let label = "a".repeat(1040);
    let mut nested = json!({"count":5});
    for _ in 0..36 {
        nested = json!({"next":nested});
    }
    let mut body = json!({"items":[nested]});
    body[&label] = json!({"message":"ok"});
    let mut fields = json!({});
    fields["item"] = json!({"$expr":format!("result.body['{label}']")});
    fields["nested"] =
        json!({"$expr":format!("result.body.items[0]{}['count'] + 2",".next".repeat(36))});
    fields["rows"] = json!({"$expr":"[result.body.items[0], {'count': 9}]"});
    let mut variables = vec![
        json!({"name":"item","type":"object","nullable":false}),
        json!({"name":"nested","type":"int","nullable":false}),
        json!({"name":"rows","type":"array","nullable":false}),
    ];
    let mut outputs = vec!["item".to_owned(), "nested".into(), "rows".into()];
    for i in 0..516 {
        let name = format!("value{i}");
        variables.push(json!({"name":name,"type":"string","nullable":false}));
        fields[&name] = json!(name);
        outputs.push(name);
    }
    let graph = json!({"variables":variables});
    let task = json!({"kind":"rest","config":{"request":{"json_body":{"data":{"$expr":"input.rows[-1].count"}}},
        "external_output":fields,"service_code":"fixture"},"inputs":["rows"],"outputs":outputs});
    let resolved = map_response(&mapping(&graph, &task).unwrap(), &json!({"body":body})).unwrap();
    assert_eq!(resolved.len(), 519);
    assert_eq!(resolved["item"]["value"]["message"]["value"], "ok");
    assert_eq!(resolved["nested"]["value"], 7);
    let (_, call) = request::intent(&task, &resolved).unwrap();
    assert_eq!(call["json_body"]["data"], 9);
}
