//! Local and REST launches share the engine's frozen definition and replay key.
use super::*;
use crate::app::process::{
    execution_plan::Plan, native_retry, rest_activities, rest_start, scheduled_admission,
    signal_starts::projection,
};
use crate::core::params::crypto::Encryption;
use sha2::{Digest, Sha256};

struct Launch {
    plan: Option<Plan>,
    graph: Value,
    start: String,
    supplied: Map<String, Value>,
    from_trigger: bool,
}

fn compile(
    xml: &str,
    args: &Value,
    allow_rest: bool,
    agent: i32,
    user: i32,
) -> Result<Launch, InferenceError> {
    let selected = projection::select(xml, args["start_event_id"].as_str(), &args["retry_context"])
        .map_err(|_| INVALID)?;
    let mut graph = selected.graph().ok_or(INVALID)?;
    let from_trigger = !selected.supplied.is_empty();
    let supplied = if !from_trigger {
        args["input"].as_object().cloned().unwrap_or_default()
    } else {
        selected.supplied
    };
    crate::app::process::native_launch::assign(&mut graph, args["actor_assignments"].as_object())
        .ok_or(INVALID)?;
    let plan = if allow_rest && rest_start::direct(&graph) {
        None
    } else {
        Plan::for_requester(&graph, agent, user)
    };
    let typed = args["typed_values"] == true;
    let (start, supplied) = match &plan {
        Some(plan) => (
            plan.start.clone(),
            plan.launch_input(supplied, typed).map_err(|_| INVALID)?,
        ),
        None if allow_rest && rest_start::direct(&graph) => {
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
        from_trigger,
        supplied,
    })
}
fn key(args: &Value) -> Result<String, InferenceError> {
    args["idempotency_key"]
        .as_str()
        .filter(|v| !v.trim().is_empty())
        .map(crate::app::process::native_launch::public_key)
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
         JOIN public.agents a ON a.id=$2 AND a.deleted_at IS NULL
         JOIN public.services s ON s.id=d.service_id AND s.code='galaris'
         WHERE d.engine_process_id=$1 AND d.deleted_at IS NULL AND d.code IS NOT NULL AND NOT d.archived
         FOR SHARE OF d,a,s")
        .bind(workflow).bind(target).fetch_optional(&mut **tx).await.map_err(database)?.ok_or(DENIED)?;
    let mut row = scheduled_admission::visible_definition(tx, target, definition, false)
        .await
        .map_err(database)?
        .ok_or(DENIED)?;
    let mut context = args["retry_context"].clone();
    native_retry::restore_entry(&mut row, &mut context).ok_or(DENIED)?;
    let xml = row.xml.as_deref().ok_or(DENIED)?;
    let requester = crate::app::agent::lock_active_manager(tx, target)
        .await
        .map_err(database)?
        .ok_or(DENIED)?;
    let launch = compile(xml, args, own && encryption.is_some(), target, requester)?;
    let mut state = json!({"eligible":true,"agent":agent,"target":target,"generation":generation,"definition":definition,"version":version,"revision":row.revision,"xml_hash":format!("{:x}",Sha256::digest(xml.as_bytes()))});
    if context.as_object().is_some_and(|map| !map.is_empty()) {
        state["retry_context"] = context;
    }
    if !args["bpmn_participant"].is_null() {
        crate::app::process::native_launch::check_participant(
            tx,
            definition,
            &row,
            &args["bpmn_participant"],
        )
        .await
        .map_err(|error| {
            if error.status().is_server_error() {
                InferenceError::Storage
            } else {
                INVALID
            }
        })?;
        state["bpmn_participant"] = args["bpmn_participant"].clone();
    }
    let selected: Map<_, _> = launch
        .supplied
        .iter()
        .filter(|(name, _)| !launch.from_trigger && args["input"].get(*name).is_some())
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect();
    let files = crate::app::process::launch_files::requests(
        args["files"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default(),
        &selected,
    )
    .ok_or(INVALID)?;
    if !files.is_empty() {
        crate::app::services::native_capabilities::file_delivery_access(tx, target).await?;
        state["files"] = Value::Array(files);
        state["import_owner"] = json!(requester);
    }
    if let Some(roles) = args["actor_assignments"]
        .as_object()
        .filter(|map| !map.is_empty())
    {
        state["actor_assignments"] = json!(roles);
    }
    match launch.plan {
        Some(plan) if plan.is_local() => (),
        Some(plan) => {
            if !own && !plan.is_scheduled() {
                return Err(DENIED);
            }
            crate::app::process::native_launch::check_requester(tx, requester, None, target, &plan)
                .await
                .map_err(|error| {
                    if error.status().is_server_error() {
                        InferenceError::Storage
                    } else {
                        DENIED
                    }
                })?;
            state["activity_owner"] = json!(requester);
            if plan.rest_services(target).next().is_some() {
                // Starting a process for another agent never borrows one
                // of that agent's accounts through a Process grant.
                if !own {
                    return Err(DENIED);
                }
                let binding = rest_start::agent_grant(tx, agent, op == Change::Retry)
                    .await
                    .map_err(|error| match error {
                        crate::app::services::rest::Error::Storage(e) => database(e),
                        crate::app::services::rest::Error::Unknown => InferenceError::Storage,
                        _ => DENIED,
                    })?;
                let mut accounts = Map::new();
                for (id, executor, service) in plan.rest_services(target) {
                    let account = crate::app::services::rest::account_version(
                        tx,
                        encryption.ok_or(DENIED)?,
                        executor,
                        service,
                    )
                    .await
                    .map_err(|error| match error {
                        crate::app::services::rest::Error::Storage(e) => database(e),
                        _ => DENIED,
                    })?;
                    accounts.insert(
                        id.to_owned(),
                        json!({"service":service,"agent":executor,"account":account}),
                    );
                }
                state["rest_nodes"] = Value::Object(accounts);
                state["rest"] = binding;
            }
        }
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

fn attach_context(origin: &mut Value, before: &Value) {
    if before["retry"]["id"].is_string() {
        origin["mcp_retry_source"] = before["retry"]["id"].clone();
    }
    if before["rest_nodes"].is_object() {
        origin["mcp_rest"] = before["rest"].clone();
        origin["mcp_rest_nodes"] = before["rest_nodes"].clone();
    }
    if let Some(context) = before["retry_context"].as_object() {
        origin
            .as_object_mut()
            .expect("Launch context is an object")
            .extend(context.clone());
    }
    if !before["bpmn_participant"].is_null() {
        origin["bpmn_participant"] = before["bpmn_participant"].clone();
    }
    if before["files"].is_array() {
        origin["native_import"] = json!(true);
        origin["files"] = before["files"].clone();
        origin["import_owner"] = before["import_owner"].clone();
    }
    if before["actor_assignments"].is_object() {
        origin["actor_assignments"] = before["actor_assignments"].clone();
    }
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
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,0))")
            .bind(format!("galaris-process-admit:{agent}:{definition}"))
        .execute(&mut **tx)
        .await
        .map_err(database)?;
    let mut row = scheduled_admission::visible_definition(tx, agent, definition, false)
        .await
        .map_err(database)?
        .ok_or(DENIED)?;
    let mut context = args["retry_context"].clone();
    native_retry::restore_entry(&mut row, &mut context).ok_or(DENIED)?;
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
        ..
    } = compile(
        xml,
        args,
        before["rest"].is_object() && before["agent"] == before["target"],
        agent,
        crate::app::agent::lock_active_manager(tx, agent)
            .await
            .map_err(database)?
            .ok_or(DENIED)?,
    )?;
    if plan.as_ref().is_some_and(|p| {
        !p.is_local()
            && !before["activity_owner"].is_number()
    }) {
        return Err(INVALID);
    }
    let fingerprint = format!(
        "{:x}",
        Sha256::digest(json!([before, work, supplied, start]).to_string())
    );
    let label = row.label.clone();
    // Legacy MCP accepted some names now reserved for internal launches.
    // Reuse a matching receipt, even when the new key would be encoded.
    let legacy = args["idempotency_key"]
        .as_str()
        .filter(|v| *v != key && v.chars().count() <= 255 && !v.contains('\0'));
    let existing:Option<(Uuid,String,Option<String>,bool)>=sqlx::query_as(
        "SELECT id,status,engine_run_id,COALESCE(deleted_at IS NULL AND launch_snapshot->>'mcp_dispatch_runtime'='rust'
         AND launch_snapshot->>'mcp_request'=$4,false) FROM public.process_runs
         WHERE launcher_agent_id=$1 AND process_id=$2 AND (idempotency_key=$3 OR (idempotency_key=$5 AND launch_snapshot->>'mcp_request'=$4))
         ORDER BY idempotency_key=$3 DESC LIMIT 1 FOR SHARE")
        .bind(agent).bind(definition).bind(&key).bind(&fingerprint).bind(legacy).fetch_optional(&mut **tx).await.map_err(database)?;
    let (run, status, engine, deduplicated) = match existing {
        Some((run, status, engine, true)) => (run, status, engine, true),
        Some(_) => return Err(DENIED),
        None if plan.is_none() => {
            let mut origin = json!({"mcp_dispatch_runtime":"rust","mcp_request":fingerprint,"mcp_rest":before["rest"]});
            attach_context(&mut origin, before);
            if before["activity_owner"].is_number() {
                origin["native_mcp_requester"] = before["activity_owner"].clone();
                origin["native_work_requester"] = before["activity_owner"].clone();
            }
            if let Some(accounts) = before.get("rest_accounts") {
                origin["mcp_rest_accounts"] = accounts.clone();
            }
            let mut savepoint = sqlx::Acquire::begin(&mut *tx).await.map_err(database)?;
            let result = Box::pin(rest_start::admit(
                &mut savepoint,
                agent,
                definition,
                row,
                graph,
                supplied,
                Some(&key),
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
            let mut origin = json!({"mcp_dispatch_runtime":"rust","mcp_request":fingerprint,
                "native_work_requester":before["activity_owner"],"native_mcp_requester":before["activity_owner"]});
            attach_context(&mut origin, before);
            let run = scheduled_admission::enqueue(
                tx,
                agent,
                definition,
                row,
                plan.ok_or(INVALID)?,
                graph,
                supplied,
                Some(&key),
                origin,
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
    if args["wait_for_completion"] == true && work.is_some() {
        crate::app::process::external_admission::wait::ensure(tx, run, agent, &label)
            .await
            .map_err(|error| {
                if error.status().is_server_error() {
                    InferenceError::Storage
                } else {
                    DENIED
                }
            })?;
    }
    Ok(
        json!({"run_id":run,"status":status,"workflow_id":args["workflow_id"],"tool":"galaris",
        "engine_run_id":engine,"deduplicated":deduplicated,"tracking_message":format!("Process started. Galaris tracking ID: {run}.")}),
    )
}
