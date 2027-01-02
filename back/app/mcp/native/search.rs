//! Approved searches resume through the durable approval dispatcher. Only an
//! explicitly enabled account may use the worker's direct read path.
use super::*;

pub(crate) fn direct(binding: &Binding) -> bool {
    binding.name == caps::search::SEARCH_WEB.name && !binding.ask
}

pub(crate) async fn prepare(
    tx: &mut Tx<'_>,
    context: &Context,
    binding: &Binding,
    call: &EffectCall,
) -> Result<caps::search::Plan, InferenceError> {
    let (_, Permit::SearchWeb) = Box::pin(admit(tx, context, binding, call)).await? else {
        return Err(InferenceError::Forbidden);
    };
    if let Context::Deep { key: Some(_), requester, .. } = context {
        return caps::search::Plan::for_requester(tx, *requester, &Value::Object(call.arguments.clone()))
            .await
            .map_err(Into::into);
    }
    let (claim, _) = context.work()?;
    caps::search::Plan::prepare(tx, claim.work_id, &Value::Object(call.arguments.clone()))
        .await
        .map_err(Into::into)
}
