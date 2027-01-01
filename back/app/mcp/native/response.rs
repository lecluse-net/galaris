//! Only the Chat effect journal may dispatch this mutation.
use super::*;
use crate::app::process::mcp::{pending, reply};

async fn checked(
    tx: &mut Tx<'_>,
    ctx: &Context,
    binding: &Binding,
    call: &EffectCall,
    mode: reply::Mode,
) -> Result<Value, InferenceError> {
    let (_, Permit::ProcessRespond(participant)) = admit(tx, ctx, binding, call).await? else {
        return Err(InferenceError::Forbidden);
    };
    reply::evaluate(tx, &participant.into_session(), mode, &call.arguments).await.map_err(Into::into)
}

/// Only current free-text human activities need an independent decision.
/// Invalid arguments remain recoverable on the normal tool rejection path.
pub(crate) async fn assessment(
    tx: &mut Tx<'_>,
    ctx: &Context,
    binding: &Binding,
    call: &EffectCall,
) -> Result<Option<Value>, InferenceError> {
    match checked(tx, ctx, binding, call, reply::Mode::Assess(binding.run)).await {
        Ok(Value::Null) | Err(InferenceError::InvalidRequest(_)) => Ok(None),
        Ok(value) => Ok(Some(value)),
        Err(error) => Err(error),
    }
}

fn rejection(message: &str) -> &'static str {
    match message {
        reply::INVALID_FILE => reply::INVALID_FILE,
        reply::INCOMPLETE => reply::INCOMPLETE,
        _ => INVALID_TOOL_ARGUMENTS,
    }
}

pub(crate) fn incomplete(assessment: &Value) -> Value {
    serde_json::json!({"reference":assessment["reference"],"completed":false,"applied":false,"instruction":reply::INCOMPLETE})
}

pub(crate) async fn after_assessment(
    tx: &mut Tx<'_>,
    ctx: &Context,
    binding: &Binding,
    call: &EffectCall,
    complete: bool,
) -> Result<Outcome, InferenceError> {
    let mode = if complete {
        reply::Mode::Apply(binding.run)
    } else {
        reply::Mode::Incomplete(binding.run)
    };
    checked(tx, ctx, binding, call, mode)
        .await
        .map(Outcome::Completed)
}

pub(crate) async fn invoke(
    tx: &mut Tx<'_>,
    ctx: &Context,
    binding: &Binding,
    call: &EffectCall,
) -> Result<Outcome, InferenceError> {
    match checked(tx, ctx, binding, call, reply::Mode::Direct(binding.run)).await {
        Ok(value) => Ok(Outcome::Completed(value)),
        Err(InferenceError::InvalidRequest(detail)) => {
            Ok(Outcome::Rejected(Value::String(rejection(detail).into())))
        }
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
    if result["completed"] == false {
        let candidate = assessment(tx, ctx, binding, call)
            .await?
            .ok_or(InferenceError::Forbidden)?;
        return if &incomplete(&candidate) == result {
            Ok(())
        } else {
            Err(InferenceError::Forbidden)
        };
    }
    let mode = if result.is_string() {
        reply::Mode::VerifyRejection(binding.run)
    } else {
        reply::Mode::Receipt
    };
    match checked(tx, ctx, binding, call, mode).await {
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
        Err(InferenceError::InvalidRequest(detail))
            if result.as_str() == Some(rejection(detail)) =>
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
    pending::verify(tx, &participant.into_session(), &call.arguments, result).await.map_err(Into::into)
}
