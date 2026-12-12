//! Only the Chat effect journal may dispatch this mutation.
use super::*;
use crate::app::process::mcp::{pending, reply};

async fn checked(
    tx: &mut Tx<'_>,
    ctx: &Context,
    binding: &Binding,
    call: &EffectCall,
    dispatch: bool,
) -> Result<Value, InferenceError> {
    let (_, Permit::ProcessRespond(participant)) = admit(tx, ctx, binding, call).await? else {
        return Err(InferenceError::Forbidden);
    };
    reply::respond(
        tx,
        &participant,
        dispatch.then_some(binding.run),
        &call.arguments,
    )
    .await
}

pub(crate) async fn invoke(
    tx: &mut Tx<'_>,
    ctx: &Context,
    binding: &Binding,
    call: &EffectCall,
) -> Result<Outcome, InferenceError> {
    match checked(tx, ctx, binding, call, true).await {
        Ok(value) => Ok(Outcome::Completed(value)),
        Err(InferenceError::InvalidRequest(_)) => Ok(Outcome::Rejected(Value::String(
            INVALID_TOOL_ARGUMENTS.into(),
        ))),
        Err(e) => Err(e),
    }
}

pub(super) async fn verify(
    tx: &mut Tx<'_>,
    ctx: &Context,
    binding: &Binding,
    call: &EffectCall,
    result: &Value,
) -> Result<(), InferenceError> {
    match checked(tx, ctx, binding, call, false).await {
        Ok(mut value) if result["applied"].is_boolean() => {
            // A replay truthfully reports applied=false even when this sealed receipt
            // records the first, successful write.
            value["applied"] = result["applied"].clone();
            if &value == result {
                Ok(())
            } else {
                Err(InferenceError::Forbidden)
            }
        }
        Err(InferenceError::InvalidRequest(_))
            if result.as_str() == Some(INVALID_TOOL_ARGUMENTS) =>
        {
            Ok(())
        }
        _ => Err(InferenceError::Forbidden),
    }
}

pub(super) async fn verify_pending(
    tx: &mut Tx<'_>,
    ctx: &Context,
    binding: &Binding,
    call: &EffectCall,
    result: &Value,
) -> Result<(), InferenceError> {
    let (_, Permit::ProcessPending(participant)) = admit(tx, ctx, binding, call).await? else {
        return Err(InferenceError::Forbidden);
    };
    pending::verify(tx, &participant, &call.arguments, result).await
}
