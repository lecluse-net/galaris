//! Bind the executor owner to the admitted Work, never to model arguments.
use super::*;
use crate::app::browser::session::Plan;

pub(crate) fn direct(binding: &Binding) -> bool {
    !binding.ask
        && caps::browser::TOOLS
            .iter()
            .any(|tool| tool.name == binding.name)
}

pub(crate) async fn prepare(
    tx: &mut Tx<'_>,
    context: &Context,
    binding: &Binding,
    call: &EffectCall,
) -> Result<Box<Plan>, InferenceError> {
    let (definition, Permit::Browser) = Box::pin(admit(tx, context, binding, call)).await? else {
        return Err(InferenceError::Forbidden);
    };
    let (claim, _) = context.work()?;
    Plan::prepare(
        tx,
        claim.agent_id,
        claim.work_id,
        claim.run_id,
        binding.connection.ok_or(InferenceError::Forbidden)?,
        &call.tool_name,
        &definition.schema,
        Value::Object(call.arguments.clone()),
    )
    .await
}

pub(crate) fn needs_observation(binding: &Binding) -> bool {
    binding.ask
        && binding.name != "browser_open"
        && caps::browser::approvals().any(|tool| tool.name == binding.name)
}

pub(crate) fn bind_observation(binding: &mut Binding, value: &Value) -> Result<(), InferenceError> {
    binding.context_hash = Some(Plan::digest(value)?);
    Ok(())
}

pub(crate) async fn observation_plan(
    tx: &mut Tx<'_>,
    context: &Context,
    binding: &Binding,
    call: &EffectCall,
) -> Result<Box<Plan>, InferenceError> {
    let (claim, _) = context.work()?;
    let tool = caps::browser::approvals()
        .find(|t| t.name == binding.name)
        .ok_or(InferenceError::Forbidden)?;
    if !context.lock(tx).await?.allows(Tool::Browser(tool))
        || binding.agent != claim.agent_id
        || binding.run != claim.run_id
        || binding.context_hash.is_some()
        || binding.name != call.tool_name
    {
        return Err(InferenceError::Forbidden);
    }
    let requester = authorize_work(tx, claim).await?.requester_user_id;
    service_reads::require_owner(tx, claim.agent_id, requester).await?;
    let (service, connection) = caps::browser::ask(tx, claim.agent_id, tool).await?;
    if binding.service != Some(service) || binding.connection != Some(connection) {
        return Err(InferenceError::Forbidden);
    }
    Plan::prepare(
        tx,
        claim.agent_id,
        claim.work_id,
        claim.run_id,
        connection,
        tool.name,
        &caps::browser::schema(tool.name),
        Value::Object(call.arguments.clone()),
    )
    .await
}
