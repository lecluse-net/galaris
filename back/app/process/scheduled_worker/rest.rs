//! Adapt legacy REST port scripts to the existing isolated activity
//! protocol. A phase has no handles. It cannot issue a service call.
//! The network operation remains owned by the durable REST attempt.
mod repetition;
use super::{Next, Node, Uuid, Value, json, python};
use crate::app::process::{
    bpmn_linear_compiler::call_profile,
    execution_plan::iteration::activity,
    mcp::preparation::collection::normalize,
    python_runner::{self, Runner},
    rest_activities::scheduled as rest,
};
use serde_json::Map;
use sha2::{Digest, Sha256};
use sqlx::{Postgres, Transaction};

type Patch = Map<String, Value>;

pub(super) fn payload(snapshot: &Value, key: &str, job: &Value) -> Option<Vec<u8>> {
    let task = activity(&snapshot["definition"]["graph"], key)?;
    let phase = job["phase"].as_str()?;
    let source = task["config"][phase].as_str()?;
    let footer = match phase {
        "preprocess" => "output = input\noutput_files = input_files",
        "postprocess" => "output = data\noutput_files = files",
        _ => return None,
    };
    let occurrence: Uuid = serde_json::from_value(job["occurrence"].clone()).ok()?;
    if task["kind"] != "rest" || job["id"] != json!(Uuid::new_v5(&occurrence, phase.as_bytes())) {
        return None;
    }
    python_runner::encode(
        "activity",
        &format!("{source}\n{footer}\n"),
        &job["phase_values"],
        &json!({}),
    )
}

pub(super) enum Progress {
    Waiting(Next),
    Applied(Patch),
    Failed(&'static str),
}

fn changes(
    task: &Value,
    graph: &Value,
    input: &Patch,
    output: &Patch,
) -> Option<(Patch, Vec<String>)> {
    let mut patch = Patch::new();
    let mut remove = Vec::new();
    for (name, item) in output {
        if input.get(name) == Some(item) {
            continue;
        }
        if !task["outputs"].as_array()?.iter().any(|key| key == name) {
            return None;
        }
        let field = graph["variables"]
            .as_array()?
            .iter()
            .find(|f| f["name"] == name.as_str())?;
        patch.insert(name.clone(), normalize(field, item, true)?);
    }
    for name in input.keys().filter(|name| !output.contains_key(*name)) {
        if !task["outputs"].as_array()?.iter().any(|key| key == name) {
            return None;
        }
        remove.push(name.clone());
    }
    Some((patch, remove))
}

pub(super) async fn step(
    tx: &mut Transaction<'_, Postgres>,
    run: Uuid,
    executor: i32,
    node: &Node,
    snapshot: &Value,
    data: &Value,
    context: &mut Value,
    native: &mut Value,
) -> Result<Progress, sqlx::Error> {
    use Progress::*;
    let graph = &snapshot["definition"]["graph"];
    let Some(task) = activity(graph, &node.node_key) else {
        return Ok(Failed("invalid_rest_transition"));
    };
    let Some((due, bound)) = repetition::begin(task, graph, data, native, context) else {
        return Ok(Failed("invalid_iteration_input"));
    };
    if !due {
        let mut empty = Patch::new();
        if node.waiting || repetition::advance(task, native, &mut empty, false).is_none() {
            return Ok(Failed("invalid_iteration_input"));
        }
        super::super::decisions::apply(tx, run, node.id, data, &empty).await?;
        return Ok(Applied(empty));
    }
    let baseline = data;
    let data = bound.as_ref().unwrap_or(baseline);
    let phase = if node.waiting {
        "postprocess"
    } else {
        "preprocess"
    };
    let Some(selected) = data.as_object().and_then(|d| rest::select(task, d)) else {
        return Ok(Failed("invalid_rest_intent"));
    };
    let receipt = if node.waiting {
        match rest::result(tx, node.id, graph, task, context).await? {
            Ok(values) => values,
            Err(error) => return Ok(Failed(error)),
        }
    } else {
        Patch::new()
    };
    let mut patch = receipt.clone();
    let mut remove = Vec::new();
    let files = if node.waiting {
        context["input_files"]
            .as_array()
            .cloned()
            .unwrap_or_default()
    } else {
        python_runner::input_files(snapshot, native, &selected)
    };
    if !node.waiting {
        context["input_files"] = json!(files);
    }
    if let Some(script) = task["config"][phase].as_str() {
        let values = if node.waiting {
            json!({"data":selected,"files":files,"output":receipt,"output_files":[]})
        } else {
            json!({"data":selected,"files":files,"input":{},"input_files":[]})
        };
        let output = if script.trim().is_empty() {
            if node.waiting {
                selected.clone()
            } else {
                Patch::new()
            }
        } else if native["python"].is_null() {
            let Some(runner) = Runner::configured() else {
                return Ok(Failed("remote_python_unavailable"));
            };
            let mut job = json!({"id":Uuid::new_v5(&node.id,phase.as_bytes()),"occurrence":node.id,
                "phase":phase,"phase_values":values,"node":node.node_key,"origin":runner.identity(),
                "input_files":files,"submitted":null,"started":chrono::Utc::now().timestamp()});
            let Some(bytes) = payload(snapshot, &node.node_key, &job) else {
                return Ok(Failed("invalid_python_inputs"));
            };
            job["digest"] = json!(hex::encode(Sha256::digest(bytes)));
            native["python"] = job;
            sqlx::query("UPDATE public.process_node_runs SET started_at=coalesce(started_at,clock_timestamp()),
                context=$2 WHERE id=$1").bind(node.id).bind(&*context).execute(&mut **tx).await?;
            sqlx::query("UPDATE public.process_runs SET engine_metadata=jsonb_set(engine_metadata,'{native}',$2),
                updated_at=clock_timestamp() WHERE id=$1")
                .bind(run).bind(&*native).execute(&mut **tx).await?;
            return Ok(Waiting(Next::Ready));
        } else {
            let job = &native["python"];
            if job["phase"] != phase
                || job["occurrence"] != json!(node.id)
                || job["stopped"] != true
                || job["phase_values"] != values
                || !job["stop"].is_null()
            {
                return Ok(Failed("isolated_code_failed"));
            }
            let Some(fields) = job["result"]["output"].as_object().cloned() else {
                return Ok(Failed("invalid_python_outputs"));
            };
            if !fields.values().all(call_profile::envelope) {
                return Ok(Failed("invalid_python_outputs"));
            }
            let Some(result) = python_runner::output_files(&job["result"]) else {
                return Ok(Failed("invalid_python_files"));
            };
            let selected_files = Value::Array(result);
            // Verify every newly introduced reference under both live principals.
            let previous = native["workspace_files"].take();
            if !python::publish_files(tx, run, executor, native, context).await? {
                return Ok(Failed("process_attachment_unavailable"));
            }
            if node.waiting {
                native["workspace_files"] = selected_files;
            } else {
                native["workspace_files"] = previous;
                context["input_files"] = selected_files;
                context.as_object_mut().unwrap().remove("output_files");
            }
            native.as_object_mut().unwrap().remove("python");
            fields
        };
        if node.waiting {
            let Some(result) = changes(task, graph, &selected, &output) else {
                return Ok(Failed("invalid_python_outputs"));
            };
            (patch, remove) = result;
        } else {
            context["rest_inputs"] = Value::Object(output);
        }
    }
    if !node.waiting {
        return Ok(
            if rest::launch(tx, run, node.id, task, data, context, native).await? {
                Waiting(Next::Release)
            } else {
                Failed("invalid_rest_intent")
            },
        );
    }
    if !super::resource_patch(tx, run, executor, graph, &patch, false).await? {
        return Ok(Failed("process_attachment_unavailable"));
    }
    if repetition::advance(task, native, &mut patch, true).is_none() {
        return Ok(Failed("invalid_iteration_output"));
    }
    if !remove.is_empty() {
        sqlx::query("WITH journal AS (
            INSERT INTO public.process_variable_changes(run_id,occurrence_id,name,origin,previous)
            SELECT r.id,$2,key,'run',r.data->key FROM public.process_runs r
            CROSS JOIN unnest($3::text[]) AS names(key) WHERE r.id=$1 AND r.data ? key)
            UPDATE public.process_runs SET data=data-$3::text[],execution_state=jsonb_set(execution_state,
            '{data_writers}',coalesce(execution_state->'data_writers','{}')-$3::text[]) WHERE id=$1")
            .bind(run).bind(node.id).bind(remove).execute(&mut **tx).await?;
    }
    super::super::decisions::apply(tx, run, node.id, baseline, &patch).await?;
    rest::complete(tx, node.id, &receipt).await?;
    Ok(Applied(patch))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn port_scripts_are_isolated_and_outputs_stay_within_the_selected_variables() {
        let task = json!({"id":"request","kind":"rest","config":{
            "preprocess":"input = data","postprocess":"data.update(output)"},"outputs":["amount"]});
        let graph =
            json!({"nodes":[task],"variables":[{"name":"amount","type":"int","nullable":false}]});
        let snapshot = json!({"definition":{"graph":graph}});
        let occurrence = Uuid::new_v4();
        let phase = |name: &str| {
            json!({"phase":name,"id":Uuid::new_v5(&occurrence,name.as_bytes()),
            "occurrence":occurrence,"phase_values":{"data":{"amount":{"type":"int","value":12}}}})
        };
        for name in ["preprocess", "postprocess"] {
            let job = phase(name);
            let request: Value =
                serde_json::from_slice(&payload(&snapshot, "request", &job).unwrap()).unwrap();
            assert_eq!(request["phase"], "activity");
            assert_eq!(request["handles"], json!({}));
            assert_eq!(request["values"]["data"]["amount"]["value"], 12);
        }
        let mut wrong = phase("preprocess");
        wrong["phase"] = json!("postprocess");
        assert!(payload(&snapshot, "request", &wrong).is_none());
        let before = json!({"amount":{"type":"int","value":12}});
        let after = json!({"amount":{"type":"int","value":13}});
        let before = before.as_object().unwrap();
        let (patch, deleted) = changes(&task, &graph, before, after.as_object().unwrap()).unwrap();
        assert_eq!(patch["amount"]["value"], 13);
        assert!(deleted.is_empty());
        assert_eq!(
            changes(&task, &graph, before, &Patch::new()).unwrap().1,
            ["amount"]
        );
        assert!(
            changes(
                &task,
                &graph,
                before,
                json!({"another":{"type":"int","value":6}})
                    .as_object()
                    .unwrap()
            )
            .is_none()
        );
    }
}
