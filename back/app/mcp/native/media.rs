use super::*;
use crate::app::{
    llm::store::specialist::avatar::WorkSource,
    multimedia::analysis::{Plan, Read},
    work::inference::tool_effects,
};
const DENY: InferenceError = InferenceError::Forbidden;
pub(super) async fn bind(
    tx: &mut Tx<'_>,
    context: &Context,
    op: Read,
) -> Result<
    (
        i32,
        i32,
        &'static str,
        Value,
        Option<(ContactDelegation, String)>,
        Permit,
    ),
    InferenceError,
> {
    let (claim, _) = context.work()?;
    let actor = authorize_work(tx, claim)
        .await?
        .requester_user_id
        .ok_or(DENY)?;
    let raw:Value=sqlx::query_scalar("SELECT coalesce(data->'native_chat_work_role_id',data#>'{native_openai,role}','null'::jsonb)
        FROM work_attempts WHERE id=$1 FOR SHARE").bind(claim.attempt_id).fetch_one(&mut **tx).await.map_err(|_|InferenceError::Storage)?;
    let role = serde_json::from_value(raw).map_err(|_| DENY)?;
    let (service, connection, hash) = op.work_access(tx, claim.agent_id, actor, role).await?;
    Ok((
        service,
        connection,
        op.tool().description,
        op.schema(),
        None,
        Permit::Media(op, hash),
    ))
}
pub(crate) async fn prepare(
    tx: &mut Tx<'_>,
    context: &Context,
    binding: &Binding,
    call: &EffectCall,
    key: &Encryption,
) -> Result<Plan, InferenceError> {
    let (_, Permit::Media(op, _)) = admit(tx, context, binding, call).await? else {
        return Err(DENY);
    };
    let (claim, lease) = context.work()?;
    let french = context.french(tx).await?;
    let plan = Box::pin(Plan::prepare(
        tx,
        claim.agent_id,
        op,
        Value::Object(call.arguments.clone()),
        Some(key),
        french,
    ))
    .await?;
    tool_effects::reserve(tx, claim, *lease, call, binding).await?;
    Ok(plan.for_work(WorkSource {
        work_id: claim.work_id,
        attempt_id: claim.attempt_id,
        run_id: claim.run_id,
    }))
}
