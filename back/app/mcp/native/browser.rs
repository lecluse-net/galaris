//! Bind the executor owner to the admitted Work, never to model arguments.
use super::*;
use crate::app::browser::session::Plan;

/// Start only after the observed action and its approval have committed.
/// The original observation remains sealed and is checked again at dispatch.
pub(crate) fn keep_pending(pool: &sqlx::PgPool, plan: &Plan, request: Uuid) {
    let Some(session) = plan.approval_session() else { return };
    let pool = pool.clone();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = pool.close_event() => return,
                _ = tokio::time::sleep(session.interval()) => {}
            }
            let pending = async {
                let mut tx = pool.begin().await.map_err(|_| InferenceError::Storage)?;
                let pending = super::approval::pending(&mut tx, request).await?;
                tx.commit().await.map_err(|_| InferenceError::Storage)?;
                Ok::<_, InferenceError>(pending)
            }.await;
            if !matches!(pending, Ok(true)) {
                return;
            }
            match session.refresh(&pool).await {
                Ok(true) => (),
                Ok(false) => return,
                Err(_) => {
                    tracing::warn!("Could not refresh the browser session awaiting approval");
                    return;
                }
            }
        }
    });
}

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
    .map_err(Into::into)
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
    let access = context.lock(tx).await?;
    if !access.allows(Tool::Browser(tool))
        || binding.agent != claim.agent_id
        || binding.run != claim.run_id
        || binding.context_hash.is_some()
        || binding.name != call.tool_name
    {
        return Err(InferenceError::Forbidden);
    }
    access.work_owner()?;
    access.check_lease(tx).await?;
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
    .map_err(Into::into)
}
