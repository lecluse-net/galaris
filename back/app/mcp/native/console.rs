//! Console sessions belong to one Work or signed direct Deep submission.
//! A model-provided run_id alone cannot authorize a command or attach to a run.
use super::*;
use crate::app::{
    connection::capabilities::State,
    console::{BoundConsole, CommandPlan, CommandRequest},
    services::native_capabilities::console::Operation,
    mcp::execution_port::work::inference::tool_effects,
};
use serde_json::json;

pub(crate) mod work;

impl Operation {
    pub(crate) fn effect(self) -> EffectPolicy {
        match self {
            Self::Exec | Self::Start | Self::Write => EffectPolicy::NonIdempotent,
            Self::Poll | Self::Stop => EffectPolicy::Idempotent,
        }
    }
}

const DENIED: InferenceError = InferenceError::Forbidden;
pub(super) const INVALID: &str = "Invalid Console arguments. Use an existing directory inside the SSH home and a run_id returned in this Work.";

pub(crate) fn command(name: &str) -> bool {
    Operation::from_name(name).is_some()
}

pub(crate) fn direct(binding: &Binding) -> bool {
    !binding.ask && command(&binding.name)
}

pub(crate) fn rejected() -> Outcome {
    Outcome::Rejected(Value::String(INVALID.into()))
}

pub(super) async fn definitions(
    tx: &mut Tx<'_>,
    access: &Access,
    context: &Context,
    key: &Encryption,
) -> Result<Vec<Definition>, InferenceError> {
    let (agent, run) = access.identity;
    let (service, connection, hash) = caps::console::binding(tx, agent).await?;
    access.execution_owner(context)?;
    // A configured but incomplete account may still be diagnosed via status.
    BoundConsole::resolve(tx, connection, agent, key)
        .await
        .map_err(|error| {
            if error == crate::app::console::ConsoleError::Storage {
                InferenceError::Storage
            } else {
                DENIED
            }
        })?;
    let mut list = Vec::new();
    let tools = Operation::ALL.map(Operation::tool);
    let policies = caps::tool_policies(tx, service, Some(connection), &tools).await?;
    for (op, policy) in Operation::ALL.into_iter().zip(policies) {
        let mode = policy.effective_state;
        if !matches!(mode, State::Ask | State::Enabled) {
            continue;
        }
        let tool = op.tool();
        list.push(Definition {
            name: tool.name.into(),
            description: tool.description.into(),
            schema: op.schema(),
            policy: op.effect(),
            binding: Binding {
                agent,
                run,
                service: Some(service),
                connection: Some(connection),
                name: tool.name.into(),
                context_hash: Some(hash),
                ask: mode == State::Ask,
                mail: None,
                requester: None,
                skill: None,
                contacts: None,
                management: None,
                documentation: None,
            },
        });
    }
    Ok(list)
}

/// Only the authenticated receipts of this very turn can supply a control
/// target. The owner is checked independently in the remote metadata.
pub(crate) fn validate(
    binding: &Binding,
    call: &EffectCall,
    receipts: &[ToolReceipt],
) -> Result<(), InferenceError> {
    let op = Operation::from_name(&binding.name).ok_or(DENIED)?;
    let args = Value::Object(call.arguments.clone());
    if let Some(target) = CommandRequest::parse(op, &args).map_err(caps::console::command_error)?.target() {
        let owned = receipts.iter().any(|receipt| {
            if receipt.rejected
                || receipt.call.operation_id != target
                || !matches!(
                    receipt.call.tool_name.as_str(),
                    "console_exec" | "console_start"
                )
                || receipt.binding.context_hash != binding.context_hash
                || receipt.binding.run != binding.run
                || receipt.binding.agent != binding.agent
                || receipt.binding.connection != binding.connection
                || receipt.binding.service != binding.service
            {
                return false;
            }
            let decoded;
            let value = if let Some(text) = receipt.content.as_str() {
                let Ok(result) = serde_json::from_str::<Value>(text) else {
                    return false;
                };
                decoded = result;
                &decoded
            } else {
                &receipt.content
            };
            value["run_id"] == json!(target)
        });
        if !owned {
            return Err(InferenceError::InvalidRequest(INVALID));
        }
    }
    Ok(())
}

async fn authority(tx: &mut Tx<'_>, context: &Context) -> Result<(i32, Uuid), InferenceError> {
    if let Context::Deep {
        claim,
        key: Some(_),
        ..
    } = context
    {
        let access = context.lock(tx).await?;
        caps::console::require_execution(tx, claim.driver.code()).await?;
        return Ok(access.identity);
    }
    let (claim, lease) = context.work()?;
    let active = authorize_work(tx, claim).await?;
    if active.lease_token != *lease
        || active.leaf.is_some()
        || active.goal_review
        || active.process_activity
        || crate::app::mcp::execution_port::work::skill_admission::authorized(tx, claim.agent_id, claim.work_id)
            .await?
            .is_some()
    {
        return Err(DENIED);
    }
    if claim.driver == WorkDriver::ClaudeEmbedded {
        caps::console::require_execution(tx, claim.driver.code()).await?;
    }
    active.owner()?;
    Ok((claim.agent_id, claim.run_id))
}

pub(crate) async fn check(
    tx: &mut Tx<'_>,
    context: &Context,
    binding: &Binding,
    call: &EffectCall,
) -> Result<CommandRequest, InferenceError> {
    let (agent, run) = authority(tx, context).await?;
    let op = Operation::from_name(&binding.name).ok_or(DENIED)?;
    if call.policy != op.effect()
        || call.tool_name != binding.name
        || call.operation_id.is_nil()
        || call.turn_id.is_nil()
        || call.tool_call_id.trim().is_empty()
        || agent != binding.agent
        || run != binding.run
    {
        return Err(DENIED);
    }
    let (service, connection, hash) = caps::console::binding(tx, agent).await?;
    let policy = caps::policy(tx, service, connection, op.tool().capability()).await?;
    let allowed = if binding.ask {
        policy.effective_state == State::Ask
            || (policy.effective_state == State::Enabled && policy.policy_source() == "connection")
    } else {
        policy.effective_state == State::Enabled
    };
    if binding.service != Some(service)
        || binding.connection != Some(connection)
        || binding.context_hash != Some(hash)
        || !allowed
    {
        return Err(DENIED);
    }
    CommandRequest::parse(op, &Value::Object(call.arguments.clone()))
        .map_err(caps::console::command_error)
}

pub(crate) async fn prepare(
    tx: &mut Tx<'_>,
    context: &Context,
    binding: &Binding,
    call: &EffectCall,
    key: &Encryption,
) -> Result<CommandPlan, InferenceError> {
    if !direct(binding) {
        return Err(DENIED);
    }
    let request = check(tx, context, binding, call).await?;
    let scope = match context {
        Context::Deep { claim, .. } => claim.submission_id,
        _ => context.work()?.0.work_id,
    };
    CommandPlan::prepare(
        tx,
        key,
        binding.agent,
        binding.connection.ok_or(DENIED)?,
        scope,
        call.operation_id,
        request,
    )
    .await
    .map_err(caps::console::command_error)
}

pub(super) async fn verify(
    tx: &mut Tx<'_>,
    context: &Context,
    binding: &Binding,
    call: &EffectCall,
    result: &Value,
) -> Result<(), InferenceError> {
    check(tx, context, binding, call).await?;
    let (claim, _) = context.work()?;
    tool_effects::verify(tx, claim, call, binding, result).await
}
