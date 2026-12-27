//! Shared retry preview and admission evidence.
use std::collections::HashMap;

use serde_json::{Value, json};
use sqlx::{FromRow, PgConnection};
use uuid::Uuid;

fn activity(kind: &str) -> bool {
    matches!(
        kind,
        "task"
            | "human_task"
            | "tool_call"
            | "rest"
            | "program"
            | "call"
            | "code"
            | "python"
            | "send_task"
            | "receive_task"
    )
}

fn activity_names(graph: &Value) -> HashMap<String, String> {
    let mut names = HashMap::new();
    let mut scopes = vec![graph];
    while let Some(scope) = scopes.pop() {
        for node in scope["nodes"].as_array().into_iter().flatten() {
            if node["body"].is_object() {
                scopes.push(&node["body"]);
            }
            let Some(id) = node["id"].as_str() else {
                continue;
            };
            let kind = node["kind"].as_str().unwrap_or_default();
            if activity(kind) || matches!(kind, "message_throw" | "signal_throw" | "multiple_throw")
            {
                let name = node["title"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .unwrap_or(id);
                names.insert(id.to_owned(), name.to_owned());
            }
        }
    }
    names
}

pub(in crate::app::process) fn linear_path(graph: &Value) -> Option<Vec<&Value>> {
    if graph["schema_version"] != "galaris.bpmn/v2" {
        return None;
    }
    let mut nodes = HashMap::new();
    let mut start = None;
    for node in graph["nodes"].as_array()? {
        let kind = node["kind"].as_str()?;
        let key = node["id"].as_str()?;
        if !(activity(kind)
            || matches!(
                kind,
                "start" | "end" | "event_none" | "timer" | "event_wait"
            ))
            || kind == "send_task"
            || node["instantiate"] == true
            || [
                "body",
                "multi_instance",
                "standard_loop",
                "start_event",
                "end_event",
                "global_task",
            ]
            .iter()
            .any(|k| !node[*k].is_null())
            || ["end_results", "throw_results"]
                .iter()
                .any(|k| node[*k].as_array().is_some_and(|v| !v.is_empty()))
            || nodes.insert(key, node).is_some()
            || kind == "start" && start.replace(key).is_some()
        {
            return None;
        }
    }
    let mut next = HashMap::new();
    for flow in graph["flows"].as_array()? {
        if !flow["condition"].is_null()
            || flow["compensation_association"] == true
            || (!flow["loop_return"].is_null() && flow["loop_return"] != false)
            || next
                .insert(flow["source"].as_str()?, flow["target"].as_str()?)
                .is_some()
        {
            return None;
        }
    }
    let mut key = start?;
    let mut path = vec![];
    loop {
        let node = nodes.remove(key)?;
        path.push(node);
        let Some(target) = next.remove(key) else {
            return (nodes.is_empty() && next.is_empty() && node["kind"] == "end").then_some(path);
        };
        key = target;
    }
}

#[derive(FromRow)]
struct Occurrence {
    node_key: String,
    status: String,
    has_input: bool,
    completed: bool,
    rejected: bool,
}

fn same_step(old: &Value, new: &Value) -> bool {
    let normalized = |v: &Value| {
        let mut fields = v.as_object().cloned().unwrap_or_default();
        for key in ["x", "y", "diagram_width", "diagram_height"] {
            fields.remove(key);
        }
        for key in ["body", "inputs", "outputs"] {
            if fields
                .get(key)
                .is_some_and(|item| item.is_null() || item.as_array().is_some_and(Vec::is_empty))
            {
                fields.remove(key);
            }
        }
        fields
    };
    normalized(old) == normalized(new)
}

fn boundary(path: &[&Value], rows: &[Occurrence]) -> Option<usize> {
    if rows.len() >= path.len() {
        return None;
    }
    let (failed, prior) = rows.split_last()?;
    let index = prior.len();
    let kind = path[index]["kind"].as_str()?;
    if failed.status != "error"
        || failed.node_key != path[index]["id"].as_str()?
        || !failed.has_input
        || !(kind == "code" || matches!(kind, "rest" | "tool_call") && failed.rejected)
    {
        return None;
    }
    for (row, node) in prior.iter().zip(path) {
        if row.node_key != node["id"].as_str()?
            || row.status != "success"
            || activity(node["kind"].as_str()?) && !row.completed
        {
            return None;
        }
    }
    Some(index)
}

fn compatible(old: &Value, path: &[&Value], index: usize, current: &Value) -> bool {
    let Some(replacement) = linear_path(current) else {
        return false;
    };
    let variables = |graph: &Value| graph["variables"].as_array().cloned().unwrap_or_default();
    replacement.len() > index
        && variables(old) == variables(current)
        && old["io_specification"] == current["io_specification"]
        && replacement[index]["id"] == path[index]["id"]
        && replacement[index]["kind"] == path[index]["kind"]
        && path[..index]
            .iter()
            .zip(&replacement)
            .all(|(a, b)| same_step(a, b))
}

pub(in crate::app::process) async fn checkpoint(
    db: &mut PgConnection,
    run: Uuid,
    graph: &Value,
) -> Result<Value, sqlx::Error> {
    let Some(path) = linear_path(graph) else {
        return Ok(Value::Null);
    };
    let rows: Vec<Occurrence> = sqlx::query_as(
        "SELECT n.node_key,n.status,
                coalesce(jsonb_typeof(n.context#>'{values,data}')='object',false) AS has_input,
                evidence.completed,evidence.rejected
         FROM public.process_node_runs n
         CROSS JOIN LATERAL (
             SELECT count(*) FILTER(WHERE a.status='completed' AND a.receipt IS NOT NULL)>0 AS completed,
                    count(*)=1 AND count(*) FILTER(WHERE a.status='failed' AND a.receipt->>'status'='rejected')=1 AS rejected
             FROM public.process_node_attempts a WHERE a.node_run_id=n.id
         ) evidence
         WHERE n.run_id=$1 ORDER BY n.admission_order,n.id LIMIT $2"
    ).bind(run).bind(path.len() as i64).fetch_all(&mut *db).await?;
    let Some(index) = boundary(&path, &rows) else {
        return Ok(Value::Null);
    };
    let definition: Option<(i32,bool,String)> = sqlx::query_as(
        "SELECT d.revision,
                (r.launch_snapshot#>>'{definition,xml}'=d.bpmn_xml AND
                 r.launch_snapshot#>'{definition,revision}'=to_jsonb(d.revision)) IS TRUE,
                d.bpmn_xml
         FROM public.process_runs r JOIN public.process_definitions d ON d.id=r.process_id
         WHERE r.id=$1 AND r.engine_code='galaris' AND r.status='error' AND r.deleted_at IS NULL
           AND r.parent_run_id IS NULL AND r.work_id IS NULL AND r.error_code IS DISTINCT FROM 'effect_outcome_unknown'
           AND r.error_code IS DISTINCT FROM 'remote_python_stop_unconfirmed'
           AND r.engine_metadata#>'{native,python,uncertain}' IS DISTINCT FROM 'true'::jsonb
           AND d.deleted_at IS NULL AND NOT d.archived AND d.bpmn_xml IS NOT NULL
           AND d.code=r.launch_snapshot->>'workflow_id'
           AND NOT EXISTS(SELECT FROM public.process_run_files f WHERE f.run_id=r.id AND f.deleted_at IS NULL)
           AND NOT EXISTS(SELECT FROM jsonb_each(r.launch_snapshot) AS s(k,v)
                          WHERE k IN ('files','start_message','start_signal',
                                      'parallel_start_receipts','called_process','compensation_source')
                            AND v NOT IN ('null','false','[]','{}','0','\"\"'))"
    ).bind(run).fetch_optional(db).await?;
    let Some((revision, unchanged, xml)) = definition else {
        return Ok(Value::Null);
    };
    // An unchanged launch already passed executable BPMN compilation. For an
    // edited definition never infer compatibility from the failed node alone.
    if !unchanged {
        let Some(model) = super::super::bpmn_linear_compiler::compile_for_execution(&xml) else {
            return Ok(Value::Null);
        };
        if !compatible(graph, &path, index, &json!(model)) {
            return Ok(Value::Null);
        }
    }
    Ok(json!({"node":path[index]["id"],"revision":revision}))
}

pub(super) async fn read(
    db: &mut PgConnection,
    run: Uuid,
    graph: &Value,
    can_read_definition: bool,
) -> Result<Value, sqlx::Error> {
    let names = activity_names(graph);
    let mut repeated: Vec<&String> = vec![];
    if !names.is_empty() {
        let keys: Vec<String> = sqlx::query_scalar(
            "SELECT DISTINCT node_key FROM public.process_node_runs
             WHERE run_id=$1 AND status='success' AND node_key=ANY($2::text[])
             ORDER BY node_key",
        )
        .bind(run)
        .bind(names.keys().cloned().collect::<Vec<_>>())
        .fetch_all(&mut *db)
        .await?;
        repeated.extend(keys.iter().filter_map(|key| names.get(key)));
    }
    let checkpoint = if can_read_definition {
        checkpoint(db, run, graph).await?
    } else {
        Value::Null
    };
    Ok(json!({"repeated":repeated,"checkpoint":checkpoint}))
}

#[test]
fn retry_checkpoint_requires_receipts_and_unmodified_prefix() {
    let graph = json!({
        "schema_version":"galaris.bpmn/v2",
        "nodes":[{"id":"start","kind":"start"},{"id":"prepare","kind":"task","config":{"prompt":"Prepare"}},
            {"id":"send","kind":"tool_call"},{"id":"end","kind":"end"}],
        "flows":[{"source":"prepare","target":"send"},{"source":"send","target":"end"},
                 {"source":"start","target":"prepare"}]
    });
    let path = linear_path(&graph).unwrap();
    let mut rows = vec![
        Occurrence {
            node_key: "start".into(),
            status: "success".into(),
            has_input: false,
            completed: false,
            rejected: false,
        },
        Occurrence {
            node_key: "prepare".into(),
            status: "success".into(),
            has_input: true,
            completed: true,
            rejected: false,
        },
        Occurrence {
            node_key: "send".into(),
            status: "error".into(),
            has_input: true,
            completed: false,
            rejected: false,
        },
    ];
    assert_eq!(boundary(&path, &rows), None);
    rows[2].rejected = true;
    let index = boundary(&path, &rows).unwrap();
    assert_eq!(path[index]["id"], "send");
    rows[1].completed = false;
    assert_eq!(boundary(&path, &rows), None);
    let mut changed = graph.clone();
    changed["nodes"][1]["x"] = json!(100);
    changed["nodes"][2]["config"] = json!({"tool":"file_create"});
    assert!(compatible(&graph, &path, index, &changed));
    changed["nodes"][1]["config"]["prompt"] = json!("Changed");
    assert!(!compatible(&graph, &path, index, &changed));
    changed["flows"][1]["target"] = json!("prepare");
    assert!(linear_path(&changed).is_none());
}
