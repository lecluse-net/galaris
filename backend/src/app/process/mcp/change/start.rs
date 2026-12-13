//! Local launches use the Process engine's frozen definition, variable typing,
//! start job, events and transaction. Only complete deterministic plans qualify.
use super::*;
use crate::app::process::{execution_plan::Plan, scheduled_admission};
use sha2::{Digest, Sha256};

fn input(plan: &Plan, args: &Value) -> Result<Map<String, Value>, InferenceError> {
    if args["files"].as_array().is_some_and(|v| !v.is_empty())
        || args["wait_for_completion"] == true
        || args["actor_assignments"]
            .as_object()
            .is_some_and(|v| !v.is_empty())
        || args["start_event_id"]
            .as_str()
            .is_some_and(|v| v != plan.start)
    {
        return Err(INVALID);
    }
    let supplied = args["input"].as_object().cloned().unwrap_or_default();
    plan.launch_input(supplied, args["typed_values"] == true)
        .map_err(|_| INVALID)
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
) -> Result<Value, InferenceError> {
    let target = if op == Change::Start {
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
    let (plan, _) = Plan::compile(xml)
        .filter(|(p, _)| p.is_local() || (p.managed_tasks() && op == Change::Start))
        .ok_or(INVALID)?;
    input(&plan, args)?;
    let activity_owner = if plan.managed_tasks() {
        Some(super::super::activity::owner(tx, agent).await?)
    } else {
        None
    };
    let mut state = json!({"eligible":true,"agent":agent,"target":target,"generation":generation,"definition":definition,"version":version,"revision":row.revision,"xml_hash":format!("{:x}",Sha256::digest(xml.as_bytes()))});
    if let Some(user) = activity_owner {
        state["activity_owner"] = json!(user);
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
    let (plan, graph) = Plan::compile(xml)
        .filter(|(p, _)| {
            p.is_local()
                || (p.managed_tasks() && before["activity_owner"].is_number() && work.is_none())
        })
        .ok_or(INVALID)?;
    let supplied = input(&plan, args)?;
    let fingerprint = format!(
        "{:x}",
        Sha256::digest(json!([before, work, supplied, plan.start]).to_string())
    );
    let existing:Option<(Uuid,String,Option<String>,bool)>=sqlx::query_as(
        "SELECT id,status,engine_run_id,COALESCE(deleted_at IS NULL AND launch_snapshot->>'mcp_dispatch_runtime'='rust'
         AND launch_snapshot->>'mcp_request'=$4,false) FROM public.process_runs
         WHERE launcher_agent_id=$1 AND process_id=$2 AND idempotency_key=$3 FOR SHARE NOWAIT")
        .bind(agent).bind(definition).bind(key).bind(&fingerprint).fetch_optional(&mut **tx).await.map_err(database)?;
    let (run, status, engine, deduplicated) = match existing {
        Some((run, status, engine, true)) => (run, status, engine, true),
        Some(_) => return Err(DENIED),
        None => {
            let run = scheduled_admission::enqueue(
                tx,
                agent,
                definition,
                row,
                plan,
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
