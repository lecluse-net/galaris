//! Typed, bounded subset of external_patch and integrate_workflow_values.
use super::{Activity, Value};
use crate::app::process::{decisions, execution_plan::scalar_reply};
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

// Missing attributes resolve to null. Only direct attribute reads are
// supported, with the same private-name restriction as Python expressions.
fn path(expression: &str) -> Option<impl Iterator<Item = &str> + Clone> {
    let mut keys = expression.split('.');
    if expression.len() > 1024
        || keys.next()? != "result"
        || keys.clone().count() > 32
        || !keys.clone().all(|key| {
            key.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
                && key.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
        })
    {
        return None;
    }
    Some(keys)
}

fn valid_leaf(template: &Value) -> bool {
    match template {
        Value::Object(map) if map.len() == 1 => template["$expr"].as_str().and_then(path).is_some(),
        other => !other.is_array() && !other.is_object(),
    }
}

fn leaf<'a>(template: &'a Value, response: &'a Value) -> Option<&'a Value> {
    if !valid_leaf(template) {
        return None;
    }
    if let Some(expr) = template["$expr"].as_str() {
        return Some(path(expr)?.fold(response, |item, key| &item[key]));
    }
    Some(template)
}

struct Mapping<'a> {
    registry: BTreeMap<&'a str, &'a Value>,
    fields: &'a Patch,
    typed: bool,
}

fn mapping<'a>(graph: &'a Value, node: &'a Value) -> Option<Mapping<'a>> {
    let config = &node["config"];
    if node["kind"] != "rest"
        || config.get("postprocess").is_some()
        || !node["multi_instance"].is_null()
        || !node["standard_loop"].is_null()
    {
        return None;
    }
    let typed = config
        .get("external_output_typed")
        .map_or(Some(false), Value::as_bool)?;
    let fields = config["external_output"].as_object()?;
    let variables = graph["variables"].as_array()?;
    if variables.len() > 512 || fields.len() > 128 {
        return None;
    }
    let mut registry = BTreeMap::new();
    for var in variables {
        let name = var["name"].as_str()?;
        if !matches!(var["type"].as_str(), Some("string" | "int" | "bool"))
            || !var["nullable"].is_boolean()
            || registry.insert(name, var).is_some()
        {
            return None;
        }
    }
    let outputs = node["outputs"]
        .as_array()?
        .iter()
        .map(Value::as_str)
        .collect::<Option<BTreeSet<_>>>()?;
    if !outputs.iter().all(|name| registry.contains_key(name)) {
        return None;
    }
    for (name, template) in fields {
        if !outputs.contains(name.as_str()) {
            return None;
        }
        if typed
            && template
                .as_object()
                .is_some_and(|o| o.len() == 2 && o.contains_key("type") && o.contains_key("value"))
        {
            if template["type"] != registry[name.as_str()]["type"]
                || !valid_leaf(&template["value"])
            {
                return None;
            }
        } else if !valid_leaf(template) {
            return None;
        }
    }
    Some(Mapping {
        registry,
        fields,
        typed,
    })
}

fn valid_data(registry: &BTreeMap<&str, &Value>, data: &Patch) -> bool {
    data.iter().all(|(name, item)| {
        registry
            .get(name.as_str())
            .is_some_and(|d| scalar_reply(d, item, true).is_some())
    }) && serde_json::to_vec(data).is_ok_and(|bytes| bytes.len() + data.len() * 5 <= 2_000_000)
}

pub(in crate::app::process) fn valid_path(graph: &Value, tasks: &[&Value]) -> bool {
    let Some(vars) = graph["variables"].as_array() else {
        return false;
    };
    let mut declarations = Patch::new();
    for var in vars {
        let Some(name) = var["name"].as_str() else {
            return false;
        };
        declarations.insert(name.to_owned(), json!({"value":null}));
    }
    !tasks.is_empty()
        && tasks.iter().all(|task| {
            crate::app::process::legacy_graph::rest_config(task).is_some()
                && mapping(graph, task).is_some()
                && super::intent(task, &declarations).is_some()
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
        && row.state["data_writers"].is_object()
        && ["integrations", "integration_results"]
            .iter()
            .all(|key| row.state.get(*key).is_none_or(Value::is_object))
        && [
            "output_files",
            "body_path",
            "scoped_outputs",
            "scoped_properties",
            "code_jobs",
        ]
        .iter()
        .all(|key| {
            row.context.get(*key).is_none_or(|v| {
                v.as_array().is_some_and(Vec::is_empty) || v.as_object().is_some_and(Map::is_empty)
            })
        })
}

fn map_response(map: &Mapping<'_>, response: &Value) -> Option<Patch> {
    let mut patch = Patch::new();
    let mut budget = 2_000_000usize;
    for (name, template) in map.fields {
        let declared = map.registry.get(name.as_str())?;
        let (raw, typed) = if map.typed && template.get("type").is_some() {
            (leaf(&template["value"], response)?, false)
        } else {
            (leaf(template, response)?, map.typed)
        };
        let scalar = if typed { &raw["value"] } else { raw };
        if scalar.is_object()
            || scalar.is_array()
            || typed
                && (raw["type"] != declared["type"]
                    || raw
                        .as_object()
                        .is_none_or(|o| o.len() != 2 || !o.contains_key("value")))
        {
            return None;
        }
        budget = budget.checked_sub(scalar.as_str().map_or(16, str::len))?;
        patch.insert(name.clone(), scalar_reply(declared, raw, typed)?);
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
            || !patch.keys().all(|k| mapping.fields.contains_key(k))
        {
            return Unsupported;
        }
        patch.clone()
    } else {
        let output = &row.receipt["output"];
        let Some(status) = output["status_code"]
            .as_u64()
            .filter(|s| (100..=599).contains(s))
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
