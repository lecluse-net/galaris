//! Local and REST launches share the engine's frozen definition and replay key.
use super::*;
use crate::app::process::{
    execution_plan::Plan, native_retry, scheduled_admission,
    signal_starts::projection,
};
use crate::core::crypto::Encryption;
use sha2::{Digest, Sha256};

struct Launch {
    plan: Plan,
    graph: Value,
    start: String,
    supplied: Map<String, Value>,
    from_trigger: bool,
}

fn compile(
    xml: &str,
    args: &Value,
    agent: i32,
    user: i32,
) -> Result<Launch, CapabilityError> {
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
    let plan = Plan::for_requester(&graph, agent, user).ok_or(INVALID)?;
    let start = plan.start.clone();
    let supplied = plan.launch_input(supplied, args["typed_values"] == true).map_err(|_| INVALID)?;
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
fn key(args: &Value) -> Result<String, CapabilityError> {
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
) -> Result<Value, CapabilityError> {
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
    let engine = crate::app::process::capabilities::engines::lock_by_code(tx, "galaris").await.map_err(database)?;
    let (definition,version,generation):(i32,i32,i32)=sqlx::query_as(
        "SELECT d.id,d.lock_version,a.authorization_version FROM public.process_definitions d
         JOIN public.agents a ON a.id=$2 AND a.deleted_at IS NULL

         WHERE d.service_id=$3 AND d.engine_process_id=$1 AND d.deleted_at IS NULL AND d.code IS NOT NULL AND NOT d.archived
         FOR SHARE OF d,a")
        .bind(workflow).bind(target).bind(engine).fetch_optional(&mut **tx).await.map_err(database)?.ok_or(DENIED)?;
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
    let launch = compile(xml, args, target, requester)?;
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
                CapabilityError::Storage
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
        crate::app::process::capabilities::files::delivery(tx, target).await?;
        state["files"] = Value::Array(files);
        state["import_owner"] = json!(requester);
    }
    if let Some(roles) = args["actor_assignments"]
        .as_object()
        .filter(|map| !map.is_empty())
    {
        state["actor_assignments"] = json!(roles);
    }
    let plan = launch.plan;
    if !plan.is_local() {
        if !own && !plan.is_scheduled() {
            return Err(DENIED);
        }
        crate::app::process::native_launch::check_requester(tx, requester, None, target, &plan)
            .await
            .map_err(|error| {
                if error.status().is_server_error() {
                    CapabilityError::Storage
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
            let nodes = plan.rest_services(target).collect();
            admit_rest(tx, encryption, agent, op, nodes, &mut state).await?;
        }
    }
    Ok(state)
}

use crate::app::process::capabilities::rest;

async fn admit_rest(
    tx: &mut Tx<'_>, encryption: Option<&crate::core::crypto::Encryption>, agent: i32,
    op: Change, plan: rest::Plan<'_>, state: &mut Value,
) -> Result<(), CapabilityError> {
    let receipt = rest::ADMIT.emit((tx, encryption.ok_or(DENIED)?, agent, op == Change::Retry, plan))
        .await.map_err(|_| CapabilityError::Storage)?.map_err(|error| match error {
            rest::Error::Storage(error) => database(error),
            rest::Error::Rejected => INVALID,
            rest::Error::Unknown => CapabilityError::Storage,
            rest::Error::Denied => DENIED,
        })?;
    state.as_object_mut().ok_or(INVALID)?.extend(receipt);
    Ok(())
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
) -> Result<Value, CapabilityError> {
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
        agent,
        crate::app::agent::lock_active_manager(tx, agent)
            .await
            .map_err(database)?
            .ok_or(DENIED)?,
    )?;
    if !plan.is_local() && !before["activity_owner"].is_number() {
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
        None => {
            let mut origin = json!({"mcp_dispatch_runtime":"rust","mcp_request":fingerprint,
                "native_work_requester":before["activity_owner"],"native_mcp_requester":before["activity_owner"]});
            attach_context(&mut origin, before);
            let run = scheduled_admission::enqueue(
                tx,
                agent,
                definition,
                row,
                plan,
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
                    CapabilityError::Storage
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
