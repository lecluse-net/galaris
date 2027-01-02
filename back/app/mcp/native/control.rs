//! Only the Chat effect journal invokes non-idempotent Work controls.
//! Reconstituting arguments from a provider response alone is insufficient.
use super::*;
use crate::app::mcp::execution_port::work::progress::{control::ConversationControl, conversation::observed_revision};

fn target(call: &EffectCall) -> Result<Uuid, InferenceError> {
    let work = call
        .arguments
        .get("work_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .and_then(|s| Uuid::parse_str(s.strip_prefix("galaris://work/").unwrap_or(s)).ok());
    if call.arguments.keys().any(|name| {
        name != "work_id"
            && (name != "reason"
                || call.tool_name != "work_cancel"
                || !(call.arguments[name].is_string() || call.arguments[name].is_null()))
    }) {
        return Err(InferenceError::InvalidRequest(INVALID_TOOL_ARGUMENTS));
    }
    work.ok_or(InferenceError::InvalidRequest(INVALID_TOOL_ARGUMENTS))
}

async fn permission(
    tx: &mut Tx<'_>,
    context: &Context,
    binding: &Binding,
    call: &EffectCall,
) -> Result<ConversationControl, InferenceError> {
    let (_, Permit::ConversationControl(permit)) = admit(tx, context, binding, call).await? else {
        return Err(InferenceError::Forbidden);
    };
    Ok(permit)
}

pub(crate) async fn invoke_conversation_control(
    tx: &mut Tx<'_>,
    context: &Context,
    binding: &Binding,
    call: &EffectCall,
    receipts: &[ToolReceipt],
) -> Result<Outcome, InferenceError> {
    let permit = permission(tx, context, binding, call).await?;
    let rejected = || Outcome::Rejected(Value::String(INVALID_TOOL_ARGUMENTS.into()));
    let Ok(id) = target(call) else {
        return Ok(rejected());
    };
    // Only a verified read of this exact round can support a command.
    for receipt in receipts
        .iter()
        .filter(|r| !r.rejected && matches!(r.call.tool_name.as_str(), "work_get" | "work_list"))
    {
        verify_receipt_with_key(
            tx,
            context,
            &receipt.binding,
            &receipt.call,
            &receipt.content,
            None,
        )
        .await?;
    }
    let Some(revision) = observed_revision(receipts, id) else {
        return Ok(rejected());
    };
    // A model can check the result and repeat the same command within
    // this turn. Only a new request or intervening control starts another run.
    let repeated = call.tool_name == "work_resume" && receipts.iter().rev()
        .find(|r| !r.rejected
            && matches!(r.call.tool_name.as_str(), "work_resume" | "work_pause" | "work_cancel")
            && target(&r.call).ok() == Some(id))
        .is_some_and(|r| r.call.tool_name == "work_resume");
    match permit.apply(tx, id, revision, repeated).await {
        Ok(value) => {
            context.lock(tx).await?;
            Ok(Outcome::Completed(value))
        }
        Err(InferenceError::InvalidRequest(_)) => Ok(rejected()),
        Err(error) => Err(error),
    }
}

pub(crate) async fn verify_conversation_control(
    tx: &mut Tx<'_>,
    context: &Context,
    binding: &Binding,
    call: &EffectCall,
    result: &Value,
) -> Result<(), InferenceError> {
    let permit = permission(tx, context, binding, call).await?;
    if result.as_str() == Some(INVALID_TOOL_ARGUMENTS) {
        return Ok(());
    }
    permit.verify(tx, target(call)?, result).await
}
