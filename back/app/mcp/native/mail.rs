use super::*;
use crate::bridge::mail::agent::Plan;
const DENIED: InferenceError = InferenceError::Forbidden;
pub(crate) const REQUIRES_PROCESSING: &str =
    "Call mail_process on this reference for authorization before requesting the message.";

pub(crate) fn is_mail_read(name: &str) -> bool {
    mail_tools::Read::WORK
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
        Context::Deep { key: Some(_), .. } if mail_tools::Read::WORK.contains(&op) => None,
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

pub(crate) enum MailDispatch {
    Local,
    Remote,
    Rejected(Outcome),
}

pub(crate) async fn prepare_mail_processing(
    tx: &mut Tx<'_>,
    context: &Context,
    binding: &mut Binding,
    call: &EffectCall,
    key: &Encryption,
) -> Result<MailDispatch, InferenceError> {
    // Freezing an outbound message may allocate an idempotency key. A bad
    // target must not consume it or leave an approval behind.
    let mut local = tx.begin().await.map_err(|_| InferenceError::Storage)?;
    let plan = match Box::pin(mail_plan(&mut local, context, binding, call, key)).await {
        Ok(plan) => plan,
        Err(error) => {
            local.rollback().await.map_err(|_| InferenceError::Storage)?;
            return reject_preparation(tx, context, binding, call, error).await
                .map(MailDispatch::Rejected);
        }
    };
    local.commit().await.map_err(|_| InferenceError::Storage)?;
    if plan.pending() {
        let proposal = plan.proposal().ok_or(DENIED)?;
        binding.service = Some(proposal.service);
        binding.connection = Some(proposal.account);
        binding.ask = true;
        binding.mail = Some(Box::new(proposal));
    }
    Ok(if !plan.pending() && call.tool_name != "mail_process" {
        MailDispatch::Remote
    } else {
        MailDispatch::Local
    })
}
