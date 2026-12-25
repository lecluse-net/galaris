use super::*;
use crate::bridge::mail::agent::Plan;
const DENIED: InferenceError = InferenceError::Forbidden;
pub(crate) const REQUIRES_PROCESSING: &str =
    "Call mail_process on this reference for authorization before requesting the message.";

pub(crate) fn is_mail_read(name: &str) -> bool {
    caps::mail::Read::WORK
        .iter()
        .any(|op| name == op.tool().name)
}

pub(crate) async fn mail_plan(
    tx: &mut Tx<'_>,
    context: &Context,
    binding: &Binding,
    call: &EffectCall,
    key: &Encryption,
) -> Result<Plan, InferenceError> {
    let (_, Permit::Mail(op, _)) = Box::pin(admit(tx, context, binding, call)).await? else {
        return Err(DENIED);
    };
    let args = Value::Object(call.arguments.clone());
    let work = match context {
        Context::Deep { key: Some(_), .. } if caps::mail::Read::WORK.contains(&op) => None,
        _ => Some(context.work()?.0.work_id),
    };
    let plan = Box::pin(Plan::prepare_in(
        tx,
        key,
        binding.agent,
        op,
        &args,
        work,
    ))
    .await?;
    Ok(plan)
}

pub(crate) async fn prepare_mail_processing(
    tx: &mut Tx<'_>,
    context: &Context,
    binding: &mut Binding,
    call: &EffectCall,
    key: &Encryption,
) -> Result<bool, InferenceError> {
    let plan = Box::pin(mail_plan(tx, context, binding, call, key)).await?;
    if plan.pending() {
        let proposal = plan.proposal().ok_or(DENIED)?;
        binding.service = Some(proposal.service);
        binding.connection = Some(proposal.account);
        binding.ask = true;
        binding.mail = Some(Box::new(proposal));
    }
    Ok(!plan.pending() && call.tool_name != "mail_process")
}
