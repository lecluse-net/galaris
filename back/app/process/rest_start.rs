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

/// Keep the synchronous first-intent contract for ordinary sequences.
/// Other shapes use the normal scheduler and exactly the same dispatcher.
pub(super) fn direct(graph: &Value) -> bool {
    graph["execution_agent_id"].is_null()
        && graph["io_specification"].is_null()
        && graph["actors"].as_array().is_none_or(Vec::is_empty)
        && !graph["variables"].as_array().is_some_and(|vars| {
            vars.iter()
                .any(|v| matches!(v["type"].as_str(), Some("File" | "Document")))
        })
        && super::scheduled_run_router::retry::linear_path(graph).is_some_and(|path| {
            let [_, body @ .., _] = path.as_slice() else {
                return false;
            };
            body.iter().any(|n| n["kind"] == "rest")
                && body.iter().all(|n| {
                    n["multi_instance"].is_null()
                        && n["standard_loop"].is_null()
                        && (n["kind"] == "rest" || n["kind"] == "task")
                        && n["config"]["preprocess"].is_null()
                        && n["config"]["postprocess"].is_null()
                        && (n["config"]["actor"].is_null()
                            || n["config"]["actor"] == "_launching_agent")
                })
        })
}

pub(super) fn inputs<'a>(
    graph: &'a Value,
    input: &Map<String, Value>,
    typed: bool,
    continuing: bool,
) -> Option<(&'a str, Map<String, Value>)> {
    let path = super::scheduled_run_router::retry::linear_path(graph)?;
    if path.len() < 3
        || (!continuing
            && path[1..path.len() - 1].iter().any(|n| n["kind"] != "rest")
            && super::execution_plan::Plan::mixed(graph).is_none())
    {
        return None;
    }
    let start = node(graph, "start")?;
    node(graph, "rest")?;
    node(graph, "end")?;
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
            supplied.insert(
                name.into(),
                scalar_reply(var, value, typed || !input.contains_key(name))?,
            );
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

pub(super) enum Launcher<'a> {
    Http(Human<'a>, Option<&'a Encryption>),
    Agent {
        work: Option<Uuid>,
        provided: &'a Value,
    },
}

/// Recheck the Process grant and exact REST account before dispatch.
pub(super) async fn agent_request(
    tx: &mut Transaction<'_, Postgres>,
    encryption: &Encryption,
    agent: i32,
    service: &str,
    request: &Value,
    retry: bool,
) -> Result<(Value, rest::Prepared), rest::Error> {
    let mut binding = agent_grant(tx, agent, retry).await?;
    let (account, prepared) = rest::versioned(tx, encryption, agent, service, request).await?;
    binding["account"] = json!(account);
    Ok((binding, prepared))
}

pub(super) async fn agent_grant(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    retry: bool,
) -> Result<Value, rest::Error> {
    use crate::app::services::{
        native_capabilities::{ProcessChange, ServiceChange},
        service_change,
    };
    let grant = Box::pin(service_change::grant(
        tx,
        agent,
        ServiceChange::Process(if retry {
            ProcessChange::Retry
        } else {
            ProcessChange::Start
        }),
    ))
    .await
    .map_err(|error| match error {
        crate::app::harness::contracts::InferenceError::Storage => rest::Error::Unknown,
        _ => rest::Error::Denied,
    })?;
    let generation = crate::app::agent::lock_authorization_version(tx, agent)
        .await
        .map_err(rest::Error::Storage)?;
    let generation = generation.ok_or(rest::Error::Denied)?;
    Ok(json!({"generation":generation,"grant":grant.hash}))
}

pub(super) async fn admit(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    definition: i32,
    row: Definition,
    mut graph: Value,
    input: Map<String, Value>,
    key: Option<&str>,
    mut origin: Value,
    launcher: Launcher<'_>,
) -> Result<Uuid, ApiError> {
    let denied = || ApiError::new(StatusCode::FORBIDDEN, "Process REST access denied");
    let (human, work, provided, http) = match launcher {
        Launcher::Http(human, encryption) => {
            if !manages_agent(tx, agent, human.user, false).await? {
                return Err(denied());
            }
            origin["http_rest_start"] = json!(true);
            let provided = human.provided;
            (Some(human), None, Some(provided), Some(encryption))
        }
        Launcher::Agent { work, provided } => {
            if !origin["mcp_rest"]["account"].is_string() {
                return Err(denied());
            }
            (None, work, provided.as_object(), None)
        }
    };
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
    let checkpoint = origin.get("retry_checkpoint");
    let path = super::scheduled_run_router::retry::linear_path(&graph).ok_or_else(unsupported)?;
    let index = match checkpoint {
        Some(saved) => path
            .iter()
            .position(|node| node["id"] == saved["node_key"])
            .ok_or_else(unsupported)?,
        None => 1,
    };
    let task = *path.get(index).ok_or_else(unsupported)?;
    let remaining = path.get(index..path.len() - 1).ok_or_else(unsupported)?;
    let tasks: Vec<_> = remaining
        .iter()
        .copied()
        .filter(|n| n["kind"] == "rest")
        .collect();
    let work_tail = tasks.len() != remaining.len();
    let starts_with_work = task["kind"] == "task";
    if starts_with_work && checkpoint.is_some() {
        return Err(unsupported());
    }
    if work_tail
        && (super::execution_plan::Plan::mixed(&graph).is_none()
            || !origin["native_work_requester"].is_number())
    {
        return Err(unsupported());
    }
    if !rest_activities::valid_path(&graph, &tasks) {
        return Err(unsupported());
    }
    let target = task["id"].as_str().ok_or_else(unsupported)?.to_owned();

    let data = match checkpoint {
        Some(saved) => saved["data"].as_object().ok_or_else(unsupported)?,
        None => &input,
    };
    let first_request = if starts_with_work {
        None
    } else {
        let service = task["config"]["service_code"]
            .as_str()
            .ok_or_else(unsupported)?
            .to_owned();
        let (ports, request) = rest_activities::intent(task, data).ok_or_else(unsupported)?;
        Some((service, ports, request))
    };
    let start_id = Uuid::new_v4();
    let activity = Uuid::new_v4();
    let attempt = Uuid::new_v4();
    let mut context = json!({"body_path":[],"forks":[],"values":{"data":data,"results":{},"files":[],"input":input},
        "token_predecessors":[],"integration_baseline":data,"input_files":[]});
    let order = if let Some(saved) = checkpoint {
        context["values"]["results"] = saved["results"].clone();
        1i32
    } else {
        let edge = graph["flows"]
            .as_array()
            .and_then(|flows| {
                flows
                    .iter()
                    .find(|f| f["source"] == start && f["target"] == target)
            })
            .and_then(|f| f["id"].as_str())
            .ok_or_else(unsupported)?;
        context["incoming_flow"] = json!(edge);
        context["token_predecessors"] = json!([start_id]);
        2
    };
    let source = checkpoint.map(|saved| saved["source_run"].clone());
    if work_tail {
        origin["rest_then_work"] = json!(true);
    }
    let run = scheduled_admission::record(
        tx,
        agent,
        definition,
        row,
        &start,
        selected
            .iter()
            .map(|name| (name, !provided.is_some_and(|p| p.contains_key(name))))
            .collect(),
        graph,
        input,
        key,
        origin,
        work,
        human,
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
    let mut metadata = json!({"native":{"schema":1,"status":"running","initialized":true,
            "paused":false,"breakpoints":[],"frontier_sequence":order}});
    if starts_with_work {
        metadata["native"]["execution_profile"] = json!(scheduled_admission::PROFILE);
        metadata["native"]["sequence"] = json!(order);
    }
    sqlx::query("UPDATE process_runs SET status='running',engine_run_id=id::text,started_at=clock_timestamp(),
        requester_user_id=CASE WHEN launch_snapshot->'rest_then_work'='true'::jsonb
            THEN (launch_snapshot->>'native_work_requester')::integer ELSE requester_user_id END,
        engine_metadata=$2,data=$4,data_revision=1,execution_state=$3 WHERE id=$1")
        .bind(run).bind(metadata)
        .bind(json!({"data_initialized":true,"data_writers":{},"integrations":{},"integration_results":{}}))
        .bind(&context["values"]["data"])
        .execute(&mut **tx).await?;
    sqlx::query("INSERT INTO process_variable_changes(run_id,name,origin,value)
        SELECT r.id,v.key,'initial',v.value FROM process_runs r CROSS JOIN LATERAL jsonb_each(r.data) v WHERE r.id=$1")
        .bind(run).execute(&mut **tx).await?;
    if let Some(source) = source {
        event(
            tx,
            run,
            "run:resumed_from_failure",
            "galaris",
            "run.resumed_from_failure",
            json!({"source_run":source,"node_key":target}),
        )
        .await?;
    } else {
        sqlx::query("INSERT INTO process_node_runs(id,run_id,node_key,occurrence,admission_order,status,context,started_at,finished_at)
            VALUES ($1,$2,$3,$1::uuid::text,1,'success','{}',clock_timestamp(),clock_timestamp())")
            .bind(start_id).bind(run).bind(start).execute(&mut **tx).await?;
    }
    if let Some((service, ports, request)) = first_request {
        sqlx::query("INSERT INTO process_node_runs(id,run_id,node_key,occurrence,admission_order,status,context,started_at)
        VALUES ($1,$2,$3,$1::uuid::text,$4,'waiting',$5,clock_timestamp())")
        .bind(activity).bind(run).bind(target).bind(order).bind(context).execute(&mut **tx).await?;
        sqlx::query(
            "INSERT INTO process_node_attempts(id,node_run_id,number,status,receipt,input)
        VALUES ($1,$2,1,'rest_ready',$3,$4)",
        )
        .bind(attempt)
        .bind(activity)
        .bind(json!({"request":request}))
        .bind(Value::Object(ports))
        .execute(&mut **tx)
        .await?;
        rest_activities::wake(tx).await?;
        // Reuse the exact graph, output mapping, state and size checks of recovery.
        // Rejection rolls the entire launch back, including events and the key.
        if !rest_activities::accepts_start(tx, attempt).await? {
            return Err(unsupported());
        }
        // Discard the private prepared request. The worker resolves live access and
        // credentials again under its attempt lock before dispatch.
        if let Some(encryption) = http {
            rest::prepare(tx, encryption, agent, &service, &request)
                .await
                .map_err(|e| match e {
                    rest::Error::Storage(error) => ApiError::from(error),
                    rest::Error::Denied => denied(),
                    rest::Error::Rejected | rest::Error::Unknown => unsupported(),
                })?;
        }
    } else {
        sqlx::query("INSERT INTO process_node_runs(id,run_id,node_key,occurrence,admission_order,status,context)
            VALUES ($1,$2,$3,$1::uuid::text,$4,'ready',$5)")
            .bind(activity).bind(run).bind(target).bind(order).bind(context).execute(&mut **tx).await?;
    }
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
