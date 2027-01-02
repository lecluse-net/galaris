use super::*;
use crate::app::{
    inference::media::WorkSource,
    multimedia::analysis::{Plan, Read},
    mcp::execution_port::work::inference::tool_effects,
};
const DENY: InferenceError = InferenceError::Forbidden;
pub(super) async fn bind(
    tx: &mut Tx<'_>,
    context: &Context,
    access: &Access,
    op: Read,
) -> Result<
    (
        i32,
        i32,
        &'static str,
        Value,
        Option<ContactScope>,
        Permit,
    ),
    InferenceError,
> {
    let (actor, role) = match context {
        Context::Work { claim, .. } => (
            access.work_requester()?.ok_or(DENY)?,
            tool_effects::requester_role(tx, claim).await?,
        ),
        Context::Conversation { requester, .. } | Context::Deep { requester, .. }
            if op == Read::Image => (*requester, None),
        _ => return Err(DENY),
    };
    let (service, connection, hash) = op.work_access(tx, access.identity.0, actor, role).await?;
    Ok((
        service,
        connection,
        op.tool().description,
        op.schema(),
        None,
        Permit::Media(op, hash),
    ))
}
pub(crate) async fn prepare(
    tx: &mut Tx<'_>,
    context: &Context,
    binding: &Binding,
    call: &EffectCall,
    key: &Encryption,
) -> Result<Plan, InferenceError> {
    let (_, Permit::Media(op, _)) = admit(tx, context, binding, call).await? else {
        return Err(DENY);
    };
    let french = context.french(tx).await?;
    let plan = Box::pin(Plan::prepare(
        tx,
        binding.agent,
        op,
        Value::Object(call.arguments.clone()),
        Some(key),
        french,
    ))
    .await?;
    let Context::Work { claim, .. } = context else {
        return Ok(plan);
    };
    Ok(plan.for_work(WorkSource {
        work_id: claim.work_id,
        attempt_id: claim.attempt_id,
        run_id: claim.run_id,
    }))
}
