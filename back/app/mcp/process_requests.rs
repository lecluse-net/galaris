//! Resolve opaque sandbox calls under the current execution authority.
use crate::app::{mcp::execution_port::checkpoint::effects::EffectCall, inference::contracts::InferenceError};
use crate::app::mcp::native;
use crate::app::mcp::execution_port::work::inference::process_operation;
use sha2::{Digest, Sha256};

use crate::{app::process::capabilities::tools, core::crypto::Encryption};
use sqlx::{Postgres, Transaction};
use serde_json::Value;
type Tx<'a> = Transaction<'a, Postgres>;

fn failure(error: InferenceError) -> tools::Error {
    match error {
        InferenceError::Storage => tools::Error::Storage,
        _ => tools::Error::Denied,
    }
}

pub(crate) fn subscribe() {
    tools::OWNER.subscribe(|(tx, agent)| Box::pin(async move {
        owner(tx, agent).await.map_err(failure)
    })).expect("unique activity owner responder");
    tools::CLOSE.subscribe(|(tx, run, work, completed)| {
        Box::pin(process_operation::close(tx, run, work, completed))
    }).expect("unique tool closure responder");
    tools::INVOKE.subscribe(|(tx, op, broker, key)| Box::pin(async move {
        let operation = process_operation::Operation {
            run: op.run, node: op.node, call: op.call, agent: op.agent,
            requester: op.requester, role: op.role, name: op.name,
        };
        let (result, binding) = dispatch(tx, &operation, broker, key).await.map_err(failure)?;
        let outcome = match result {
            native::Outcome::Completed(value) | native::Outcome::Observed(value, _) =>
                tools::Outcome::Completed(value),
            native::Outcome::Rejected(_) => tools::Outcome::Rejected,
            native::Outcome::WaitingForInput(_) => return Err(tools::Error::Denied),
            native::Outcome::ApprovalRequired(id) => tools::Outcome::ApprovalRequired(id, binding),
        };
        Ok((operation.id(), outcome))
    })).expect("unique tool execution responder");
}

async fn owner(tx: &mut Tx<'_>, agent: i32) -> Result<i32, InferenceError> {
    use crate::app::services::native_capabilities as caps;
    let requester = crate::app::agent::lock_manager(tx, agent)
        .await
        .map_err(|_| InferenceError::Storage)?
        .ok_or(InferenceError::Forbidden)?;
    let permissions = crate::core::authorize::lock_granted_codes_in(
        tx, requester, None, &["WORK_EDIT", "PROCESS_LAUNCH", "PROCESS_ADMIN"],
    ).await.map_err(|_| InferenceError::Storage)?;
    if !permissions.contains("WORK_EDIT")
        || !(permissions.contains("PROCESS_LAUNCH") || permissions.contains("PROCESS_ADMIN"))
    {
        return Err(InferenceError::Forbidden);
    }
    caps::process_tool_access(tx, agent, &caps::PROCESS_COMPLETE).await?;
    Ok(requester)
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
