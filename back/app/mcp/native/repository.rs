use super::*;
use crate::app::code::presentation::Scope;

pub(super) async fn scope(
    tx: &mut Tx<'_>,
    context: &Context,
    access: &Access,
) -> Result<Scope, InferenceError> {
    match context {
        Context::Conversation { claim, requester, .. } => {
            Scope::admit(
                tx,
                claim.agent_id,
                *requester,
                access.room()?,
                claim.round_id,
                None,
            )
            .await
        }
        Context::Work { claim, .. } => {
            let user = access.work_owner()?;
            let row = crate::app::conversation::inference::lock_repository_origin(
                tx, claim.work_id, claim.agent_id, user,
            )
            .await?;
            let grant =
                Scope::admit(tx, claim.agent_id, user, row.0, row.1, Some(claim.work_id)).await?;
            if grant.connection != row.2 {
                return Err(InferenceError::Forbidden);
            }
            Ok(grant)
        }
        _ => Err(InferenceError::Forbidden),
    }
}

pub(super) async fn apply(
    tx: &mut Tx<'_>,
    scope: Scope,
    call: &EffectCall,
    prior: Option<&Value>,
) -> Result<Outcome, InferenceError> {
    match scope
        .show(tx, Value::Object(call.arguments.clone()), prior)
        .await
    {
        Ok(v) => Ok(Outcome::Completed(v)),
        Err(InferenceError::InvalidRequest(_)) => Ok(Outcome::Rejected(Value::String(
            INVALID_TOOL_ARGUMENTS.into(),
        ))),
        Err(e) => Err(e),
    }
}

pub(crate) async fn invoke(
    tx: &mut Tx<'_>,
    context: &Context,
    binding: &Binding,
    call: &EffectCall,
) -> Result<Outcome, InferenceError> {
    if !matches!(context, Context::Conversation { .. }) {
        return Err(InferenceError::Forbidden);
    }
    let (_, Permit::Repository(scope)) = admit(tx, context, binding, call).await? else {
        return Err(InferenceError::Forbidden);
    };
    apply(tx, scope, call, None).await
}

pub(super) async fn verify(
    tx: &mut Tx<'_>,
    context: &Context,
    binding: &Binding,
    call: &EffectCall,
    result: &Value,
) -> Result<(), InferenceError> {
    let (_, Permit::Repository(scope)) = admit(tx, context, binding, call).await? else {
        return Err(InferenceError::Forbidden);
    };
    match apply(tx, scope, call, Some(result)).await? {
        Outcome::Completed(value) | Outcome::Rejected(value) if value == *result => Ok(()),
        _ => Err(InferenceError::Forbidden),
    }
}
