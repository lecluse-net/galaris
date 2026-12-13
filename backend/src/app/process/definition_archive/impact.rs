//! Recheck accessible direct callers on every confirmation. Never expose an
//! inaccessible definition or accept a stale confirmation after a caller edit.
use std::{collections::HashMap, fmt::Write};

use futures_util::TryStreamExt;
use sha2::{Digest, Sha256};

use super::*;
use crate::app::process::{
    bpmn_linear_compiler::compile_with_admission,
    call_targets::accepts,
    run_access::{NATIVE_ACL, PRINCIPALS, SHARE_CONFIG},
};

fn items(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

fn typed(model: &Value) -> bool {
    model["declared_executable"] != false && model["graph"]["schema_version"] == "galaris.bpmn/v2"
}

fn variable<'a>(graph: &'a Value, name: &Value) -> Option<&'a Value> {
    items(&graph["variables"])
        .iter()
        .find(|var| var["name"] == *name)
}

fn incompatible(target: &Value, parent: &Value, requested: &[Value]) -> Option<String> {
    if !typed(target) {
        return Some("The called process must be executable and use typed variables".into());
    }
    let graph = &target["graph"];
    for name in requested {
        let declared = items(&graph["nodes"])
            .iter()
            .any(|node| node["kind"] == "end" && items(&node["outputs"]).contains(name));
        if !declared
            || !variable(parent, name)
                .zip(variable(graph, name))
                .is_some_and(|(to, from)| accepts(to, from))
        {
            return Some(format!(
                "Incompatible output variable {}",
                name.as_str().unwrap_or_default()
            ));
        }
    }
    None
}

// An ordinary split requires every successor to guarantee the output. A
// parallel split starts all its branches, so just one producer is sufficient.
fn guaranteed(model: &Value, name: &Value) -> bool {
    let graph = &model["graph"];
    let mut predecessors: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut remaining = HashMap::<&str, usize>::new();
    for flow in items(&graph["flows"]) {
        if let (Some(a), Some(b)) = (flow["source"].as_str(), flow["target"].as_str()) {
            predecessors.entry(b).or_default().push(a);
            *remaining.entry(a).or_default() += 1;
        }
    }
    let mut start = None;
    let mut pending = Vec::new();
    for node in items(&graph["nodes"]) {
        let Some(id) = node["id"].as_str() else {
            continue;
        };
        match node["kind"].as_str() {
            Some("start") => start = Some(id),
            Some("parallel") => {
                remaining.insert(id, 1);
            }
            Some("end") if items(&node["outputs"]).contains(name) => pending.push(id),
            _ => {}
        }
    }
    while let Some(id) = pending.pop() {
        if Some(id) == start {
            return true;
        }
        for &parent in predecessors.get(id).into_iter().flatten() {
            if let Some(count) = remaining.get_mut(parent)
                && *count != 0
            {
                *count -= 1;
                if *count == 0 {
                    pending.push(parent);
                }
            }
        }
    }
    false
}

fn reason(old: &Value, new: Option<&Value>, parent: &Value, node: &Value) -> Option<String> {
    let outputs = items(&node["outputs"]);
    if incompatible(old, parent, outputs).is_some() {
        return None;
    }
    let Some(new) = new else {
        return Some("archived".into());
    };
    incompatible(new, parent, outputs).or_else(|| {
        outputs
            .iter()
            .any(|name| guaranteed(old, name) && !guaranteed(new, name))
            .then(|| "conditional_output".into())
    })
}

// The browser may submit a confirmation issued by Python. Preserve the
// sorted keys, separator spacing and ASCII escapes of its JSON digest.
fn legacy(value: &Value) -> String {
    match value {
        Value::Array(values) => format!(
            "[{}]",
            values.iter().map(legacy).collect::<Vec<_>>().join(", ")
        ),
        Value::Object(fields) => {
            let mut keys: Vec<_> = fields.keys().collect();
            keys.sort_unstable();
            format!(
                "{{{}}}",
                keys.into_iter()
                    .map(|k| format!("{}: {}", legacy(&json!(k)), legacy(&fields[k])))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        }
        _ => {
            let mut out = String::new();
            for c in value.to_string().chars() {
                if c < '\u{7f}' {
                    out.push(c);
                } else {
                    for unit in c.encode_utf16(&mut [0; 2]) {
                        write!(out, "\\u{unit:04x}").unwrap();
                    }
                }
            }
            out
        }
    }
}

pub(in crate::app::process) fn update_digest(xml: &str, sources: Option<&Value>) -> String {
    hex::encode(Sha256::digest(legacy(&json!([xml, sources]))))
}

pub(in crate::app::process) async fn check(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    row: &Current,
    code: &str,
    replacement: Option<(String, &Value)>,
    review: Option<&str>,
) -> Result<Option<Response>, ApiError> {
    if row.archived {
        return Ok(None);
    }
    let (change, proposed) = match replacement {
        Some((identity, model)) => (identity, Some(model)),
        None => ("archive".into(), None),
    };
    let mut digest = Sha256::new();
    digest.update(legacy(&json!([code, row.revision, change])));
    let mut callers = vec![];
    let mut truncated = false;
    let global = authorize::check_any_in(&mut **tx, actor, &["AGENT_MANAGE_ALL"]).await?;
    let admin = authorize::check_any_in(&mut **tx, actor, &["PROCESS_ADMIN"]).await?;
    let sql = format!(
        "{PRINCIPALS}
        SELECT d.code,d.label,d.bpmn_xml FROM public.process_definitions d {SHARE_CONFIG}
        WHERE d.id<>$1 AND d.code IS NOT NULL AND d.deleted_at IS NULL AND NOT d.archived
          AND strpos(d.bpmn_xml,$6)>0 AND strpos(d.bpmn_xml,'callActivity')>0 AND {NATIVE_ACL}
        ORDER BY d.label,d.id"
    );
    let mut rows = sqlx::query_as::<_, (String, String, String)>(&sql)
        .bind(row.id)
        .bind(actor.user.id)
        .bind(global)
        .bind(None::<i32>)
        .bind(admin)
        .bind(code)
        .fetch(&mut **tx);
    let mut old = None;
    while let Some((caller, title, xml)) = rows.try_next().await? {
        let unsupported = || {
            ApiError::new(
                StatusCode::CONFLICT,
                "Cannot verify Process call compatibility",
            )
        };
        if old.is_none() {
            old = definition_detail::compiled(&row.bpmn_xml);
        }
        let previous = old.as_ref().ok_or_else(unsupported)?;
        if !typed(previous) || proposed == Some(previous) {
            return Ok(None);
        }
        let graph = tokio::task::spawn_blocking(move || {
            serde_json::to_value(compile_with_admission(&xml, false)?).ok()
        })
        .await
        .map_err(|_| ApiError::internal())?
        .ok_or_else(unsupported)?;
        let mut scopes = vec![(&graph, Vec::<&Value>::new())];
        while let Some((parent, path)) = scopes.pop() {
            for node in items(&parent["nodes"]) {
                if node["body"].is_object() {
                    let mut child = path.clone();
                    child.push(&node["id"]);
                    scopes.push((&node["body"], child));
                }
                if node["kind"] != "call"
                    || node["config"]["direct_call"] != true
                    || node["config"]["process_code"].as_str().map(str::trim) != Some(code)
                {
                    continue;
                }
                // Nested scopes inherit the root variable registry in the local compiler.
                let Some(reason) = reason(previous, proposed, &graph, node) else {
                    continue;
                };
                let label = if node["title"] == "" {
                    &node["id"]
                } else {
                    &node["title"]
                };
                let entry = json!({"code":caller,"title":title,"node":label,"reason":reason});
                digest.update(legacy(&json!([entry, path, node["id"]])));
                if callers.len() < 50 {
                    callers.push(entry);
                } else {
                    truncated = true;
                }
            }
        }
    }
    let expected = hex::encode(digest.finalize());
    if (!callers.is_empty() || review.is_some()) && review != Some(expected.as_str()) {
        let detail = json!({"code":"process_call_impact","callers":callers,"truncated":truncated,"review":expected});
        return Ok(Some(
            (StatusCode::CONFLICT, Json(json!({"detail":detail}))).into_response(),
        ));
    }
    Ok(None)
}

#[test]
fn confirmation_survives_python_to_rust_handoff_with_non_ascii_titles() {
    // Produced independently with json.dumps and hashlib in the Python backend.
    let mut digest = Sha256::new();
    digest.update(legacy(&json!(["child", 3, "archive"])));
    digest.update(legacy(&json!([
        {"code":"parent","title":"Révision 📁","node":"Review","reason":"archived"},
        ["pool"],"activity"
    ])));
    assert_eq!(
        hex::encode(digest.finalize()),
        "85049545bf1c0aeaec31d7a4ab70a8b62829027367404c6ded1464ff47c9da6b"
    );
}

#[test]
fn restoring_an_exclusive_split_can_break_a_previously_guaranteed_output() {
    let output = json!({"name":"result","type":"int","nullable":false});
    let parent = json!({"variables":[output]});
    let node = json!({"outputs":["result"]});
    let previous = json!({"graph":{
        "schema_version":"galaris.bpmn/v2", "variables":[output],
        "nodes":[{"id":"s","kind":"start"},{"id":"p","kind":"parallel"},
            {"id":"a","kind":"end","outputs":["result"]},{"id":"b","kind":"end"}],
        "flows":[{"source":"s","target":"p"},{"source":"p","target":"a"},{"source":"p","target":"b"}]
    }});
    let mut proposed = previous.clone();
    proposed["graph"]["nodes"][1]["kind"] = json!("if");
    assert_eq!(
        reason(&previous, Some(&proposed), &parent, &node).as_deref(),
        Some("conditional_output")
    );
    assert_eq!(reason(&proposed, Some(&previous), &parent, &node), None);
    proposed["graph"]["variables"][0]["type"] = json!("bool");
    assert_eq!(
        reason(&previous, Some(&proposed), &parent, &node).as_deref(),
        Some("Incompatible output variable result")
    );
}
