//! Admit exactly the REST continuation that the v2 worker can complete.
//! Nothing is sent here. The immutable request belongs to one attempt.
use super::{
    definition_owner::manages_agent,
    execution_plan::scalar_reply,
    realtime::{self, Status},
    rest_activities,
    scheduled_admission::{self, Definition, Human, event},
};
use crate::{
    app::services::rest,
    core::{http::ApiError, params::crypto::Encryption},
};
use axum::http::StatusCode;
use serde_json::{Map, Value, json};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

fn unsupported() -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        "Unsupported Process REST activity",
    )
}

fn node<'a>(graph: &'a Value, kind: &str) -> Option<&'a Value> {
    graph["nodes"]
        .as_array()?
        .iter()
        .find(|node| node["kind"] == kind)
}

pub(super) fn inputs<'a>(
    graph: &'a Value,
    input: &Map<String, Value>,
) -> Option<(&'a str, Map<String, Value>)> {
    if graph["schema_version"] != "galaris.bpmn/v2"
        || graph["nodes"].as_array()?.len() != 3
        || graph["flows"].as_array()?.len() != 2
        || !graph["execution_agent_id"].is_null()
    {
        return None;
    }
    let start = node(graph, "start")?;
    let task = node(graph, "rest")?;
    node(graph, "end")?;
    // Only literal requests can be recovered without a separate evaluation step.
    if task.get("inputs").is_some() || !literal(&task["config"]["request"]) {
        return None;
    }
    let selected = start["inputs"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    if input
        .keys()
        .any(|k| !selected.iter().any(|v| v == k.as_str()))
    {
        return None;
    }
    let mut supplied = Map::new();
    for var in graph["variables"].as_array().into_iter().flatten() {
        let name = var["name"].as_str()?;
        if let Some(value) = input.get(name).or_else(|| var.get("default")) {
            supplied.insert(name.into(), scalar_reply(var, value, true)?);
        }
    }
    if selected
        .iter()
        .any(|k| !k.as_str().is_some_and(|s| supplied.contains_key(s)))
    {
        return None;
    }
    Some((start["id"].as_str()?, supplied))
}

fn literal(v: &Value) -> bool {
    match v {
        Value::Array(values) => values.iter().all(literal),
        Value::Object(entries) => entries
            .iter()
            .all(|(k, v)| !k.starts_with('$') && literal(v)),
        _ => true,
    }
}

pub(super) async fn admit(
    tx: &mut Transaction<'_, Postgres>,
    encryption: Option<&Encryption>,
    agent: i32,
    definition: i32,
    row: Definition,
    mut graph: Value,
    input: Map<String, Value>,
    key: Option<&str>,
    mut origin: Value,
    human: Human<'_>,
) -> Result<Uuid, ApiError> {
    let denied = || ApiError::new(StatusCode::FORBIDDEN, "Process REST access denied");
    if !manages_agent(tx, agent, human.user, false).await? {
        return Err(denied());
    }
    // Normalize only implicit compiler defaults used by the frozen v2 reader.
    if graph.get("variables").is_none() {
        graph["variables"] = json!([]);
    }
    for n in graph["nodes"].as_array_mut().ok_or_else(unsupported)? {
        if n["kind"] == "rest" {
            if n.get("outputs").is_none() {
                n["outputs"] = json!([]);
            }
            if n["config"].get("external_output").is_none() {
                n["config"]["external_output"] = json!({});
            }
        } else if n["config"] == json!({"actor":"_launching_agent"}) {
            n["config"] = json!({});
        }
    }
    let first = node(&graph, "start").ok_or_else(unsupported)?;
    let start = first["id"].as_str().ok_or_else(unsupported)?.to_owned();
    let selected = first["inputs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect::<Vec<_>>();
    let task = node(&graph, "rest").ok_or_else(unsupported)?;
    let target = task["id"].as_str().ok_or_else(unsupported)?.to_owned();
    let edge = graph["flows"]
        .as_array()
        .and_then(|flows| {
            flows
                .iter()
                .find(|f| f["source"] == start && f["target"] == target)
        })
        .and_then(|f| f["id"].as_str())
        .ok_or_else(unsupported)?
        .to_owned();
    let service = task["config"]["service_code"]
        .as_str()
        .ok_or_else(unsupported)?
        .to_owned();
    let request = task["config"]["request"].clone();
    let start_id = Uuid::new_v4();
    let activity = Uuid::new_v4();
    let attempt = Uuid::new_v4();
    let context = json!({"body_path":[],"forks":[],"values":{"data":input,"results":{},"files":[],"input":input},
        "incoming_flow":edge,"token_predecessors":[start_id],"integration_baseline":input,"input_files":[]});
    origin["http_rest_start"] = json!(true);
    let run = scheduled_admission::record(
        tx,
        agent,
        definition,
        row,
        &start,
        selected
            .iter()
            .map(|name| (name, !human.provided.contains_key(name)))
            .collect(),
        graph,
        input,
        key,
        origin,
        None,
        Some(human),
    )
    .await
    .map_err(|e| match e {
        scheduled_admission::Error::Storage(error) => ApiError::from(error),
        _ => unsupported(),
    })?;
    sqlx::query("UPDATE process_start_jobs SET status='done' WHERE run_id=$1")
        .bind(run)
        .execute(&mut **tx)
        .await?;
    sqlx::query("UPDATE process_runs SET status='running',engine_run_id=id::text,started_at=clock_timestamp(),
        engine_metadata=$2,data=input,data_revision=1,execution_state=$3 WHERE id=$1")
        .bind(run).bind(json!({"native":{"schema":1,"status":"running","initialized":true,
            "paused":false,"breakpoints":[],"frontier_sequence":2}}))
        .bind(json!({"data_initialized":true,"data_writers":{},"integrations":{},"integration_results":{}}))
        .execute(&mut **tx).await?;
    sqlx::query("INSERT INTO process_variable_changes(run_id,name,origin,value)
        SELECT r.id,v.key,'initial',v.value FROM process_runs r CROSS JOIN LATERAL jsonb_each(r.data) v WHERE r.id=$1")
        .bind(run).execute(&mut **tx).await?;
    sqlx::query("INSERT INTO process_node_runs(id,run_id,node_key,occurrence,admission_order,status,context,started_at,finished_at)
        VALUES ($1,$2,$3,$1::uuid::text,1,'success','{}',clock_timestamp(),clock_timestamp()),
               ($4,$2,$5,$4::uuid::text,2,'waiting',$6,clock_timestamp(),NULL)")
        .bind(start_id).bind(run).bind(start).bind(activity).bind(target).bind(context).execute(&mut **tx).await?;
    sqlx::query(
        "INSERT INTO process_node_attempts(id,node_run_id,number,status,receipt)
        VALUES ($1,$2,1,'rest_ready',$3)",
    )
    .bind(attempt)
    .bind(activity)
    .bind(json!({"request":request}))
    .execute(&mut **tx)
    .await?;
    // Reuse the exact graph, output mapping, state and size checks of recovery.
    // Rejection rolls the entire launch back, including events and the key.
    if !rest_activities::accepts_start(tx, attempt).await? {
        return Err(unsupported());
    }
    // Discard the private prepared request. The worker resolves live access and
    // credentials again under its attempt lock before dispatch.
    rest::prepare(tx, encryption, agent, &service, &request)
        .await
        .map_err(|e| match e {
            rest::Error::Storage(error) => ApiError::from(error),
            rest::Error::Denied => denied(),
            rest::Error::Rejected | rest::Error::Unknown => unsupported(),
        })?;
    event(
        tx,
        run,
        "engine:start:accepted",
        "galaris",
        "engine.start.accepted",
        json!({"from":"queued","to":"running","accepted":true,"engine_run_id":run}),
    )
    .await?;
    realtime::updated(tx, run, Status::Running).await?;
    Ok(run)
}
