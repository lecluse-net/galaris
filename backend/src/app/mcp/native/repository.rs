use super::*;
use crate::app::code::presentation::Scope;

pub(super) async fn scope(tx: &mut Tx<'_>, context: &Context) -> Result<Scope, InferenceError> {
    match context {
        Context::Conversation { claim, requester } => {
            let active = authorize_round(tx, claim).await?;
            Scope::admit(
                tx,
                claim.agent_id,
                *requester,
                active.room_id,
                claim.round_id,
                None,
            )
            .await
        }
        Context::Work { claim, .. } => {
            let user = authorize_work(tx, claim)
                .await?
                .requester_user_id
                .ok_or(InferenceError::Forbidden)?;
            service_reads::require_owner(tx, claim.agent_id, Some(user)).await?;
            let row=sqlx::query_as::<_,(Uuid,Uuid,i32)>("SELECT r.room_id,r.id,w.messenger_connection_id
              FROM public.work w JOIN public.conversation_work_links l ON l.work_id=w.id
              JOIN public.conversation_rounds r ON r.id=l.round_id AND r.requester_user_id=w.requester_user_id
              JOIN public.messenger_rooms m ON m.id=r.room_id AND m.connection_id=w.messenger_connection_id
              WHERE w.id=$1 AND w.agent_id=$2 AND w.requester_user_id=$3 AND w.message_platform='internal'
              AND w.parent_id IS NULL AND w.source_work_id IS NULL AND w.goal_id IS NULL AND w.topic_id IS NULL AND w.plan IS NULL
              ORDER BY r.created_at DESC,r.id DESC LIMIT 1 FOR SHARE OF w,l,r")
              .bind(claim.work_id).bind(claim.agent_id).bind(user)
              .fetch_optional(&mut **tx).await.map_err(|_|InferenceError::Storage)?.ok_or(InferenceError::Forbidden)?;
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
