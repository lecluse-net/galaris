//! A runner receives opaque invocation-scoped handles. Resolve them against
//! the frozen node, under the live launcher's and agent's permissions.
use super::{Plan, Run};
use crate::app::process::{native_launch, python_runner};
use crate::app::services::rest;
use crate::core::crypto::Encryption;
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

#[cfg(test)]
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

use crate::app::{orchestration::checkpoint::effects::EffectCall, inference::contracts::InferenceError};
use crate::app::mcp::native;
use crate::app::orchestration::work::inference::process_operation;
use sha2::{Digest, Sha256};
use sqlx::Acquire;

pub(super) async fn close(tx: &mut Tx<'_>, run: Uuid, job: &Value) -> Result<(), sqlx::Error> {
    if let Ok(work) = serde_json::from_value::<Uuid>(job["broker"]["work"].clone()) {
        process_operation::close(
            tx,
            run,
            work,
            job["broker"]["reply"]["status"] == "completed",
        )
        .await?;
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
    let operation = process_operation::Operation {
        run: run.id,
        node,
        call: id,
        agent,
        requester,
        role,
        name,
    };
    let mut effect = tx.begin().await?;
    let result = Box::pin(dispatch(&mut effect, &operation, &job["broker"], key)).await;
    match result {
        Err(InferenceError::Storage) => {
            effect.rollback().await?;
            return Err(sqlx::Error::Protocol(
                "Could not save an isolated service receipt".into(),
            ));
        }
        Err(_) => {
            effect.rollback().await?;
            reject(job);
        }
        Ok((outcome, binding)) => {
            effect.commit().await?;
            job["broker"]["work"] = json!(operation.id());
            match outcome {
                native::Outcome::Completed(value) | native::Outcome::Observed(value, _) => {
                    job["broker"]["reply"] = json!({"status":"completed","output":{"value":value}});
                }
                native::Outcome::Rejected(_) => reject(job),
                native::Outcome::ApprovalRequired(request) => {
                    job["broker"]["approval"] = json!(request);
                    job["broker"]["binding"] = json!(binding);
                    return Ok(());
                }
            }
        }
    }
    close(tx, run.id, job).await
}

async fn dispatch(
    tx: &mut Tx<'_>,
    operation: &process_operation::Operation<'_>,
    broker: &Value,
    key: Option<&Encryption>,
) -> Result<(native::Outcome, String), InferenceError> {
    let denied = InferenceError::Forbidden;
    let key = key.ok_or(denied)?;
    let (claim, lease_token) = operation.admit(tx).await?;
    let turn_id = claim.run_id;
    let context = native::Context::Work { claim, lease_token };
    let tool = native::catalogue_with_key(tx, &context, Some(key))
        .await?
        .into_iter()
        .find(|tool| tool.name == operation.name)
        .ok_or(denied)?;
    let arguments = broker["call"]["arguments"]
        .as_object()
        .cloned()
        .ok_or(denied)?;
    let mut binding = tool.for_call(&arguments).binding;
    let call = EffectCall {
        operation_id: operation.id(),
        turn_id,
        tool_call_id: operation.call.to_string(),
        tool_name: tool.name,
        arguments,
        policy: tool.policy,
    };
    binding.bind_contact_account(tx, &call).await?;
    let fingerprint = hex::encode(Sha256::digest(
        serde_json::to_vec(&binding).map_err(|_| denied)?,
    ));
    let outcome = if let Some(request) = broker.get("approval") {
        if broker["binding"] != fingerprint || !binding.requires_approval() {
            return Err(denied);
        }
        let request = serde_json::from_value(request.clone()).map_err(|_| denied)?;
        Box::pin(native::resume(tx, &context, &binding, &call, request, key)).await?
    } else {
        let outcome = Box::pin(native::invoke_with_approval(
            tx, &context, &binding, &call, key,
        ))
        .await?;
        if let native::Outcome::ApprovalRequired(request) = &outcome {
            let native::Context::Work { claim, lease_token } = &context else {
                return Err(denied);
            };
            process_operation::park(tx, key, claim, *lease_token, *request, &binding, &call)
                .await?;
        }
        outcome
    };
    Ok((outcome, fingerprint))
}
