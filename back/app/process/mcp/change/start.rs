//! Local and REST launches share the engine's frozen definition and replay key.
use super::*;
use crate::app::process::{
    bpmn_linear_compiler, execution_plan::Plan, rest_activities, rest_start, scheduled_admission,
};
use crate::core::params::crypto::Encryption;
use sha2::{Digest, Sha256};

struct Launch {
    plan: Option<Plan>,
    graph: Value,
    start: String,
    supplied: Map<String, Value>,
}

fn compile(xml: &str, args: &Value, allow_rest: bool) -> Result<Launch, InferenceError> {
    if args["files"].as_array().is_some_and(|v| !v.is_empty())
        || args["wait_for_completion"] == true
        || args["actor_assignments"]
            .as_object()
            .is_some_and(|v| !v.is_empty())
    {
        return Err(INVALID);
    }
    let supplied = args["input"].as_object().cloned().unwrap_or_default();
    let graph =
        serde_json::to_value(bpmn_linear_compiler::compile_for_execution(xml).ok_or(INVALID)?)
            .map_err(|_| INVALID)?;
    let plan = Plan::from_frozen(&graph);
    let typed = args["typed_values"] == true;
    let (start, supplied) = match &plan {
        Some(plan) => (
            plan.start.clone(),
            plan.launch_input(supplied, typed).map_err(|_| INVALID)?,
        ),
        None if allow_rest => {
            let (id, values) =
                rest_start::inputs(&graph, &supplied, typed, false).ok_or(INVALID)?;
            (id.to_owned(), values)
        }
        None => return Err(INVALID),
    };
    if args["start_event_id"].as_str().is_some_and(|v| v != start) {
        return Err(INVALID);
    }
    Ok(Launch {
        plan,
        graph,
        start,
        supplied,
    })
}
fn key(args: &Value) -> Result<&str, InferenceError> {
    args["idempotency_key"]
        .as_str()
        .filter(|v| {
            !v.trim().is_empty() && v.chars().count() <= 255 && !v.starts_with("calendar-trigger:")
        })
        .ok_or(INVALID)
}
pub(super) async fn snapshot(
    tx: &mut Tx<'_>,
    agent: i32,
    level: &str,
    op: Change,
    args: &Value,
    encryption: Option<&Encryption>,
) -> Result<Value, InferenceError> {
    let own = matches!(op, Change::Start | Change::Retry);
    let target = if own {
        agent
    } else {
        integer(&args["agent_id"])?
    };
    if target != agent {
        match level {
            "team" => {
                crate::app::agent::directory::management::lock_shared_team(tx, agent, target)
                    .await?
            }
            "all" => {}
            _ => return Err(DENIED),
        }
    }
    let workflow = args["workflow_id"].as_str().ok_or(INVALID)?;
    key(args)?;
    let (definition,version,generation):(i32,i32,i32)=sqlx::query_as(
        "SELECT d.id,d.lock_version,a.authorization_version FROM public.process_definitions d
         JOIN public.agents a ON a.id=d.agent_id AND a.deleted_at IS NULL
         JOIN public.services s ON s.id=d.service_id AND s.code='galaris'
         WHERE d.engine_process_id=$1 AND d.agent_id=$2 AND d.deleted_at IS NULL AND d.code IS NOT NULL AND NOT d.archived
         FOR SHARE OF d,a,s NOWAIT")
        .bind(workflow).bind(target).fetch_optional(&mut **tx).await.map_err(database)?.ok_or(DENIED)?;
    let row = scheduled_admission::visible_definition(tx, target, definition, false)
        .await
        .map_err(database)?
        .ok_or(DENIED)?;
    let xml = row.xml.as_deref().ok_or(DENIED)?;
    let launch = compile(xml, args, own && encryption.is_some())?;
    let mut state = json!({"eligible":true,"agent":agent,"target":target,"generation":generation,"definition":definition,"version":version,"revision":row.revision,"xml_hash":format!("{:x}",Sha256::digest(xml.as_bytes()))});
    match launch.plan {
        Some(plan) if plan.managed_tasks() && own => {
            state["activity_owner"] = json!(super::super::activity::owner(tx, agent).await?);
        }
        Some(plan) if plan.is_local() => (),
        Some(_) => return Err(INVALID),
        None => {
            let path = crate::app::process::scheduled_run_router::retry::linear_path(&launch.graph)
                .ok_or(INVALID)?;
            if Plan::mixed(&launch.graph).is_some() {
                state["activity_owner"] = json!(super::super::activity::owner(tx, agent).await?);
            }
            let task = path
                .iter()
                .find(|node| node["kind"] == "rest")
                .ok_or(INVALID)?;
            let service = task["config"]["service_code"].as_str().ok_or(INVALID)?;
            let binding = if path[1]["kind"] == "rest" {
                let (_, request) =
                    rest_activities::intent(task, &launch.supplied).ok_or(INVALID)?;
                Box::pin(rest_start::agent_request(
                    tx,
                    encryption.ok_or(DENIED)?,
                    agent,
                    service,
                    &request,
                    op == Change::Retry,
                ))
                .await
                .map(|(binding, _)| binding)
            } else {
                rest_start::agent_grant(tx, agent, op == Change::Retry).await
            }
            .map_err(|e| match e {
                crate::app::services::rest::Error::Storage(e) => database(e),
                crate::app::services::rest::Error::Rejected => INVALID,
                crate::app::services::rest::Error::Unknown => InferenceError::Storage,
                _ => DENIED,
            })?;
            let mut binding = binding;
            if path.len() > 3 {
                let mut accounts = Map::new();
                if binding["account"].is_string() {
                    accounts.insert(service.to_owned(), binding["account"].clone());
                }
                for node in path.iter().filter(|node| node["kind"] == "rest") {
                    let code = node["config"]["service_code"].as_str().ok_or(INVALID)?;
                    if !accounts.contains_key(code) {
                        let version = crate::app::services::rest::account_version(
                            tx,
                            encryption.ok_or(DENIED)?,
                            agent,
                            code,
                        )
                        .await
                        .map_err(|e| match e {
                            crate::app::services::rest::Error::Storage(e) => database(e),
                            _ => DENIED,
                        })?;
                        accounts.insert(code.to_owned(), Value::String(version));
                    }
                }
                binding["account"] = accounts[service].clone();
                state["rest_accounts"] = Value::Object(accounts);
            }
            state["rest"] = binding;
        }
    }
    Ok(state)
}

pub(super) async fn apply(
    tx: &mut Tx<'_>,
    args: &Value,
    before: &Value,
    work: Option<Uuid>,
) -> Result<Value, InferenceError> {
    let agent = integer(&before["target"])?;
    let definition = integer(&before["definition"])?;
    let work = if before["target"] == before["agent"] {
        work
    } else {
        None
    };
    let key = key(args)?;
    let locked: bool =
        sqlx::query_scalar("SELECT pg_try_advisory_xact_lock(hashtextextended($1,0))")
            .bind(format!("galaris-process-admit:{agent}:{definition}"))
            .fetch_one(&mut **tx)
            .await
            .map_err(database)?;
    if !locked {
        return Err(DENIED);
    }
    let row = scheduled_admission::visible_definition(tx, agent, definition, false)
        .await
        .map_err(database)?
        .ok_or(DENIED)?;
    let xml = row.xml.as_deref().ok_or(DENIED)?;
    if before["xml_hash"] != format!("{:x}", Sha256::digest(xml.as_bytes()))
        || before["revision"] != row.revision
    {
        return Err(DENIED);
    }
    let Launch {
        plan,
        graph,
        supplied,
        start,
    } = compile(
        xml,
        args,
        before["rest"].is_object() && before["agent"] == before["target"],
    )?;
    if plan.as_ref().is_some_and(|p| {
        !p.is_local()
            && !(p.managed_tasks() && before["activity_owner"].is_number() && work.is_none())
    }) {
        return Err(INVALID);
    }
    let fingerprint = format!(
        "{:x}",
        Sha256::digest(json!([before, work, supplied, start]).to_string())
    );
    let existing:Option<(Uuid,String,Option<String>,bool)>=sqlx::query_as(
        "SELECT id,status,engine_run_id,COALESCE(deleted_at IS NULL AND launch_snapshot->>'mcp_dispatch_runtime'='rust'
         AND launch_snapshot->>'mcp_request'=$4,false) FROM public.process_runs
         WHERE launcher_agent_id=$1 AND process_id=$2 AND idempotency_key=$3 FOR SHARE NOWAIT")
        .bind(agent).bind(definition).bind(key).bind(&fingerprint).fetch_optional(&mut **tx).await.map_err(database)?;
    let (run, status, engine, deduplicated) = match existing {
        Some((run, status, engine, true)) => (run, status, engine, true),
        Some(_) => return Err(DENIED),
        None if plan.is_none() => {
            let mut origin = json!({"mcp_dispatch_runtime":"rust","mcp_request":fingerprint,"mcp_rest":before["rest"]});
            if before["activity_owner"].is_number() {
                if work.is_some() {
                    return Err(INVALID);
                }
                origin["native_work_requester"] = before["activity_owner"].clone();
            }
            if let Some(accounts) = before.get("rest_accounts") {
                origin["mcp_rest_accounts"] = accounts.clone();
            }
            if before["retry"]["id"].is_string() {
                origin["mcp_retry_source"] = before["retry"]["id"].clone();
            }
            let mut savepoint = sqlx::Acquire::begin(&mut *tx).await.map_err(database)?;
            let result = Box::pin(rest_start::admit(
                &mut savepoint,
                agent,
                definition,
                row,
                graph,
                supplied,
                Some(key),
                origin,
                rest_start::Launcher::Agent {
                    work,
                    provided: &args["input"],
                },
            ))
            .await;
            let run = match result {
                Ok(run) => {
                    savepoint.commit().await.map_err(database)?;
                    run
                }
                Err(error) => {
                    savepoint.rollback().await.map_err(database)?;
                    return Err(if error.status().is_server_error() {
                        InferenceError::Storage
                    } else {
                        INVALID
                    });
                }
            };
            (run, "running".into(), Some(run.to_string()), false)
        }
        None => {
            let run = scheduled_admission::enqueue(
                tx,
                agent,
                definition,
                row,
                plan.ok_or(INVALID)?,
                graph,
                supplied,
                Some(key),
                json!({"mcp_dispatch_runtime":"rust","mcp_request":fingerprint,"native_work_requester":before["activity_owner"]}),
                work,
                None,
            )
            .await
            .map_err(|e| match e {
                scheduled_admission::Error::Storage(e) => database(e),
                _ => DENIED,
            })?;
            if let Some(user) = before["activity_owner"].as_i64() {
                sqlx::query("UPDATE public.process_runs SET requester_user_id=$2 WHERE id=$1")
                    .bind(run)
                    .bind(i32::try_from(user).map_err(|_| DENIED)?)
                    .execute(&mut **tx)
                    .await
                    .map_err(database)?;
            }
            (run, "queued".into(), None, false)
        }
    };
    Ok(
        json!({"run_id":run,"status":status,"workflow_id":args["workflow_id"],"tool":"galaris",
        "engine_run_id":engine,"deduplicated":deduplicated,"tracking_message":format!("Process started. Galaris tracking ID: {run}.")}),
    )
}
