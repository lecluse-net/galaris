//! A Service generation Work has a smaller tool catalogue. Rebinding and
//! replay use the same path and account checks as discovery.
use super::*;
use crate::app::{skill::change::files::Pending, work::inference::tool_effects};

pub(crate) fn direct(binding: &Binding) -> bool {
    binding.name == caps::FILE_CREATE.name && !binding.ask && binding.context_hash.is_some()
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

pub(crate) async fn prepare(
    tx: &mut Tx<'_>,
    context: &Context,
    binding: &Binding,
    call: &EffectCall,
) -> Result<(Outcome, Option<Pending>), InferenceError> {
    let mut effect = tx.begin().await.map_err(|_| InferenceError::Storage)?;
    let (_, Permit::CreateServiceSkill(path)) =
        Box::pin(admit(&mut effect, context, binding, call)).await?
    else {
        return Err(InferenceError::Forbidden);
    };
    let (claim, lease) = context.work()?;
    tool_effects::reserve(&mut effect, claim, *lease, call, binding).await?;
    let (outcome, pending) = match tool_effects::service_skill::stage(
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
    };
    let result = match &outcome {
        Outcome::Completed(value) | Outcome::Rejected(value) => value,
        Outcome::Observed(..) | Outcome::ApprovalRequired(_) => return Err(InferenceError::Forbidden),
    };
    tool_effects::finish(&mut effect, claim, call, binding, result).await?;
    effect.commit().await.map_err(|_| InferenceError::Storage)?;
    Ok((outcome, pending))
}
