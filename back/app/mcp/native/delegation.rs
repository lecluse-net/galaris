use super::*;
use crate::app::inference::store::InferenceStore;
use crate::app::mcp::execution_port::work::{native_text::delegation, progress};
use sqlx::Acquire;

pub(super) fn message_schema() -> Value {
    serde_json::json!({"type":"object","additionalProperties":false,
    "required":["user","message","wait_for_reply"],
    "properties":{
        "user":{"type":"string","pattern":"^agent:[0-9]{1,10}$"},
        "message":{"type":"string","minLength":1},
        "service_code":{"type":"string","enum":["chat"]},
        "channel":{"type":"string","enum":["internal"]},
        "wait_for_reply":{"type":"boolean","enum":[true]}
    }})
}

pub(super) async fn source(
    tx: &mut Tx<'_>,
    context: &Context,
    access: &Access,
    dialogue: bool,
) -> Result<(i32, i32, [u8; 32]), InferenceError> {
    // The SDK catalogue is fixed for the turn. Whether the preceding
    // calls still permit delegation is checked again inside invoke.
    let (claim, lease) = context.work()?;
    let user = progress::control::locked_actor(tx, access.work()?, *lease).await?;
    let catalogue = claim.driver == crate::app::mcp::execution_port::work::inference::WorkDriver::ClaudeEmbedded;
    check_source(tx, context, user, dialogue, catalogue).await
}

async fn check_source(
    tx: &mut Tx<'_>,
    context: &Context,
    user: i32,
    dialogue: bool,
    catalogue: bool,
) -> Result<(i32, i32, [u8; 32]), InferenceError> {
    let (claim, lease) = context.work()?;
    if crate::app::mcp::execution_port::work::inference::tool_effects::personal_reader(tx, claim.agent_id, claim.work_id)
        .await
        .map_err(|_| InferenceError::Storage)?
        != Some(user)
        && !delegation::chat_source(tx, claim.work_id, claim.attempt_id, user).await?
    {
        return Err(InferenceError::Forbidden);
    }
    let pinned = delegation::lock_source(tx, claim, *lease, catalogue)
        .await?
        .ok_or(InferenceError::Forbidden)?;
    let (service, connection, scope) = if dialogue {
        let account = caps::dialogue_account(tx, claim.agent_id, true).await?;
        if pinned.is_some_and(|id| id != account.1) {
            return Err(InferenceError::Forbidden);
        }
        account
    } else {
        delegation::account(tx, claim.agent_id).await?
    };
    Ok((
        service,
        connection,
        Sha256::digest(format!("{user}:{scope}:{}", claim.attempt_id)).into(),
    ))
}

pub(crate) async fn invoke(
    tx: &mut Tx<'_>,
    context: &Context,
    binding: &Binding,
    call: &EffectCall,
    key: &Encryption,
    store: &InferenceStore,
) -> Result<Uuid, InferenceError> {
    match admit(tx, context, binding, call).await?.1 {
        Permit::Delegate(_) => {}
        Permit::Recipient(grant) if grant.peer && is_peer(call) => {}
        _ => return Err(InferenceError::Forbidden),
    }
    let (claim, lease) = context.work()?;
    if claim.driver == crate::app::mcp::execution_port::work::inference::WorkDriver::ClaudeEmbedded {
        let user = progress::control::actor(tx, claim, *lease).await?;
        check_source(tx, context, user, is_peer(call), false).await?;
    }
    let user = progress::control::actor(tx, claim, *lease).await?;
    let mut savepoint = tx.begin().await.map_err(|_| InferenceError::Storage)?;
    let result = delegation::run(
        &mut savepoint,
        store,
        key,
        claim.agent_id,
        (claim.work_id, user),
        Value::Object(call.arguments.clone()),
        Some(call.operation_id),
        Some((claim.attempt_id, call.tool_name == caps::PEER_MESSAGE.name)),
    )
    .await;
    match result {
        Ok(id) => {
            savepoint
                .commit()
                .await
                .map_err(|_| InferenceError::Storage)?;
            Ok(id)
        }
        Err(err) => {
            savepoint
                .rollback()
                .await
                .map_err(|_| InferenceError::Storage)?;
            match err {
                crate::app::mcp::execution_port::work::LaunchError::Storage(_)
                | crate::app::mcp::execution_port::work::LaunchError::Inference(InferenceError::Storage) => {
                    Err(InferenceError::Storage)
                }
                crate::app::mcp::execution_port::work::LaunchError::Inference(error @ InferenceError::MissingModel(_)) => Err(error),
                _ => Err(InferenceError::InvalidRequest(
                    "Peer Work unavailable or invalid objective",
                )),
            }
        }
    }
}
