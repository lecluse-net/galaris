//! Package writes from a Service generation or weekly review Work use the
//! same commit guard and the same live admission as ordinary Work calls.
use super::*;
use crate::app::{skill::change::files::Pending, mcp::execution_port::work::inference::tool_effects};

pub(crate) fn direct(binding: &Binding, call: &EffectCall) -> bool {
    !binding.ask
        && ((binding.name == caps::FILE_CREATE.name && binding.context_hash.is_some())
            || (binding.name == caps::ReviewOperation::Learn.tool().name
                && matches!(
                    call.arguments
                        .get("operation")
                        .and_then(|op| op["action"].as_str()),
                    Some("CREATE" | "REVISE")
                )))
}

pub(super) fn signature(path: &str, connection: i32) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update(connection.to_be_bytes());
    hash.update(path.as_bytes());
    hash.finalize().into()
}

pub(super) async fn bind(
    tx: &mut Tx<'_>,
    target: &str,
    mut definition: Definition,
) -> Result<(Definition, Permit), InferenceError> {
    let connection =
        crate::app::skill::files::authorize_service_skill(tx, definition.binding.agent).await?;
    definition.binding.context_hash = Some(signature(target, connection));
    definition.description = "Create the requested REST Service SKILL.md in a separate turn. Provide the complete UTF-8 Markdown including YAML frontmatter. Existing packages are never overwritten.".into();
    definition.schema = serde_json::json!({"type":"object","properties":{
        "path":{"type":"string","enum":[target]},
        "content":{"type":"string"},
        "encoding":{"type":"string","enum":["utf-8","base64"]}
    },"required":["path","content"],"additionalProperties":false});
    Ok((definition, Permit::CreateServiceSkill(target.to_owned())))
}

pub(super) async fn review_result(
    tx: &mut Tx<'_>,
    review: &crate::app::goal::mcp::review::Review,
    args: &serde_json::Map<String, Value>,
    receipt: Option<&Value>,
    with_files: bool,
) -> Result<(Value, Option<Pending>), InferenceError> {
    use crate::app::{goal::mcp::review::ReviewResult, skill::learning};
    match Box::pin(review.call(tx, args, receipt)).await? {
        ReviewResult::Complete(value) => Ok((value, None)),
        ReviewResult::Replay { agent, prefix, operation, receipt } => {
            learning::authorize_receipt(tx, agent, &prefix, &operation, &receipt).await?;
            Ok((receipt, None))
        }
        ReviewResult::Learn { agent, prefix, evidence, operation } => {
            Box::pin(learning::apply_judgement(
                tx, agent, &prefix, &evidence, &operation, with_files,
            )).await
        }
    }
}

pub(crate) async fn prepare(
    tx: &mut Tx<'_>,
    context: &Context,
    binding: &Binding,
    call: &EffectCall,
) -> Result<(Outcome, Option<Pending>), InferenceError> {
    let mut effect = tx.begin().await.map_err(|_| InferenceError::Storage)?;
    let (_, permit) = Box::pin(admit(&mut effect, context, binding, call)).await?;
    let (claim, lease) = context.work()?;
    tool_effects::reserve(&mut effect, claim, *lease, call, binding).await?;
    let (outcome, pending) = match permit {
        Permit::Review(review) if direct(binding, call) => {
            match Box::pin(review_result(&mut effect, &review, &call.arguments, None, true)).await {
                Ok((receipt, guard)) => (Outcome::Completed(receipt), guard),
                Err(InferenceError::InvalidRequest(_)) => (
                    Outcome::Rejected(Value::String(INVALID_TOOL_ARGUMENTS.into())),
                    None,
                ),
                Err(e) => return Err(e),
            }
        }
        Permit::CreateServiceSkill(path) => match tool_effects::service_skill::stage(
        &mut effect,
        claim.agent_id,
        claim.work_id,
        call.operation_id,
        &path,
        &Value::Object(call.arguments.clone()),
    )
    .await
    {
        Ok(Some((receipt, pending))) => (Outcome::Completed(receipt), Some(pending)),
        Ok(None) => (
            Outcome::Rejected(Value::String(tool_effects::service_skill::EXISTS.into())),
            None,
        ),
        Err(InferenceError::InvalidRequest(_)) => (
            Outcome::Rejected(Value::String(INVALID_TOOL_ARGUMENTS.into())),
            None,
        ),
        Err(e) => return Err(e),
        },
        _ => return Err(InferenceError::Forbidden),
    };
    let result = match &outcome {
        Outcome::Completed(value) | Outcome::Rejected(value) => value,
        Outcome::Observed(..) | Outcome::WaitingForInput(_) | Outcome::ApprovalRequired(_) => return Err(InferenceError::Forbidden),
    };
    tool_effects::finish(&mut effect, claim, call, binding, result).await?;
    effect.commit().await.map_err(|_| InferenceError::Storage)?;
    Ok((outcome, pending))
}
