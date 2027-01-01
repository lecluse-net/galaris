//! A runner receives opaque invocation-scoped handles. Resolve them against
//! the frozen node, under the live launcher's and agent's permissions.
use super::{Plan, Run};
use crate::app::process::{native_launch, python_runner};
use crate::app::process::capabilities::rest;
use crate::core::crypto::Encryption;
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

#[cfg(all(test, galaris_server))]
#[path = "../tests/scheduled_worker/broker/mod.rs"]
mod tests;

type Tx<'a> = Transaction<'a, Postgres>;

// A sandbox can confirm its own stop without knowing what happened to a
// service request that the server had already dispatched on its behalf.
pub(super) fn unresolved(job: &Value) -> bool {
    job["uncertain"] == true
        || (job["broker"]["started"] == true && job["broker"].get("reply").is_none())
}

pub(super) fn register(job: &mut Value, call: Value) -> bool {
    let Some(id) = call["id"].as_str() else {
        return false;
    };
    if let Some(current) = job["broker"].get("call") {
        if current["id"] == id {
            return current == &call;
        }
        if job["broker"].get("reply").is_none() {
            return false;
        }
    }
    if job["seen_calls"].get(id).is_some() {
        return false;
    }
    job["seen_calls"][id] = json!(true);
    job["broker"] = json!({"call":call});
    true
}

fn reject(job: &mut Value) {
    job["broker"]["reply"] = json!({"status":"rejected","error":"The requested service is unavailable for this activity"});
}

fn capability<'a>(plan: &'a Plan, job: &Value) -> Option<(Uuid, Uuid, &'a str, &'a str)> {
    let call = &job["broker"]["call"];
    let invocation = serde_json::from_value(job["id"].clone()).ok()?;
    let id = serde_json::from_value(call["id"].clone()).ok()?;
    let requested: Uuid = serde_json::from_value(call["handle"].clone()).ok()?;
    let (_, (kind, name)) = plan
        .python_capabilities(job["node"].as_str()?)?
        .into_iter()
        .find(|(alias, _)| python_runner::handle(invocation, alias) == requested)?;
    Some((invocation, id, kind, name))
}

pub(super) async fn prepare(
    tx: &mut Tx<'_>,
    run: &Run,
    plan: &Plan,
    job: &mut Value,
    key: Option<&Encryption>,
) -> Result<Option<rest::Prepared>, sqlx::Error> {
    if job["broker"]["started"] == true {
        // An external request can have succeeded even if its worker died.
        // Never repeat it or report a rejection as a confirmed non-effect.
        job["uncertain"] = json!(true);
        job["stop"] = json!("error");
        return Ok(None);
    }
    let Some((invocation, id, kind, name)) = capability(plan, job) else {
        reject(job);
        return Ok(None);
    };
    let agent = plan.executor(
        job["node"].as_str().unwrap_or_default(),
        run.launcher_agent_id,
    );
    let Some(owner) = run.launch_snapshot["native_work_requester"]
        .as_i64()
        .and_then(|n| i32::try_from(n).ok())
    else {
        reject(job);
        return Ok(None);
    };
    let valid = sqlx::query(
        "SELECT id FROM process_node_runs WHERE id=$1 AND run_id=$2 AND node_key=$3
        AND status='ready' AND started_at IS NOT NULL AND finished_at IS NULL FOR UPDATE",
    )
    .bind(invocation)
    .bind(run.id)
    .bind(job["node"].as_str())
    .fetch_optional(&mut **tx)
    .await?
    .is_some();
    if !valid
        || !native_launch::still_allowed(tx, run.id, &run.launch_snapshot, true).await?
        || crate::app::agent::lock_active_manager(tx, agent).await? != Some(owner)
    {
        reject(job);
        close(tx, run.id, job).await?;
        return Ok(None);
    }
    if kind == "mcp" {
        return invoke(tx, run, job, key, invocation, id, name, agent, owner)
            .await
            .map(|()| None);
    }
    match rest::prepare(tx, key, agent, name, &job["broker"]["call"]["arguments"]).await {
        Ok(request) => {
            job["broker"]["started"] = json!(true);
            Ok(Some(request))
        }
        Err(rest::Error::Storage(error)) => Err(error),
        Err(_) => {
            reject(job);
            Ok(None)
        }
    }
}

pub(super) fn finish(job: &mut Value, result: Result<Value, rest::Error>) {
    if let Ok(value) = result {
        job["broker"]["reply"] = json!({"status":"completed","output":value});
    } else {
        job["stop"] = json!("error");
        job["uncertain"] = json!(true);
    }
}

use crate::app::process::capabilities::{tools, unavailable};
use sqlx::Acquire;

pub(super) async fn close(tx: &mut Tx<'_>, run: Uuid, job: &Value) -> Result<(), sqlx::Error> {
    if let Ok(work) = serde_json::from_value::<Uuid>(job["broker"]["work"].clone()) {
        tools::CLOSE.emit((tx, run, work, job["broker"]["reply"]["status"] == "completed"))
            .await.map_err(unavailable)??;
    }
    Ok(())
}

async fn invoke(
    tx: &mut Tx<'_>,
    run: &Run,
    job: &mut Value,
    key: Option<&Encryption>,
    node: Uuid,
    id: Uuid,
    name: &str,
    agent: i32,
    requester: i32,
) -> Result<(), sqlx::Error> {
    let Ok(role) = serde_json::from_value(run.launch_snapshot["http_role_id"].clone()) else {
        reject(job);
        return close(tx, run.id, job).await;
    };
    let operation = tools::Operation {
        run: run.id,
        node,
        call: id,
        agent,
        requester,
        role,
        name,
    };
    let mut effect = tx.begin().await?;
    let result = tools::INVOKE.emit((&mut effect, operation, &job["broker"], key))
        .await.map_err(unavailable)?;
    match result {
        Err(tools::Error::Storage) => {
            effect.rollback().await?;
            return Err(sqlx::Error::Protocol(
                "Could not save an isolated service receipt".into(),
            ));
        }
        Err(_) => {
            effect.rollback().await?;
            reject(job);
        }
        Ok((work, outcome)) => {
            effect.commit().await?;
            job["broker"]["work"] = json!(work);
            match outcome {
                tools::Outcome::Completed(value) => {
                    job["broker"]["reply"] = json!({"status":"completed","output":{"value":value}});
                }
                tools::Outcome::Rejected => reject(job),
                tools::Outcome::ApprovalRequired(request, binding) => {
                    job["broker"]["approval"] = json!(request);
                    job["broker"]["binding"] = json!(binding);
                    return Ok(());
                }
            }
        }
    }
    close(tx, run.id, job).await
}
