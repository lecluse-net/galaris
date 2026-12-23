//! Public accounting for Claude directory reads. Only the encrypted checkpoint
//! owns the arguments, result and provider ID. This projection grants no access.
use super::*;
use crate::app::{harness::contracts::AIMessage, llm::store};

fn identity(
    key: &Encryption,
    submission: Uuid,
    provider_id: &str,
    name: &str,
    arguments: &Map<String, Value>,
) -> Result<Uuid, InferenceError> {
    // The SDK may reorder the directory's scalar arguments before the callback.
    let ordered: BTreeMap<_, _> = arguments.iter().collect();
    let bytes = serde_json::to_vec(&(submission, provider_id, name, ordered))
        .map_err(|_| InferenceError::Storage)?;
    let digest = key.authenticate(b"galaris:deep:directory:v1", &bytes);
    Ok(Uuid::from_bytes(
        digest[..16]
            .try_into()
            .map_err(|_| InferenceError::Storage)?,
    ))
}

/// Record the whole batch against the precise turn before releasing the last frame.
pub(crate) async fn propose(
    pool: &PgPool,
    key: &Encryption,
    turn: Uuid,
    submission: Uuid,
    messages: &[AIMessage],
) -> Result<(), InferenceError> {
    let denied = InferenceError::Forbidden;
    let mut tools = Vec::new();
    for message in messages {
        let Some(provider_id) = message.tool_call_external_id.as_deref() else {
            continue;
        };
        let name = message.tool_name.as_deref().ok_or(denied)?;
        crate::app::mcp::native::console::work::WorkTool::from_name(name).ok_or(denied)?;
        let arguments = message.tool_arguments.as_ref().ok_or(denied)?;
        let id = identity(key, submission, provider_id, name, arguments)?;
        tools.push(json!({"id":id, "type":"function", "name":name, "status":"pending"}));
    }
    if tools.is_empty() {
        return Err(denied);
    }
    store::propose_deep_tools(pool, turn, submission, json!(tools))
        .await
        .map_err(|_| InferenceError::Storage)?
        .then_some(())
        .ok_or(denied)
}

/// The Deep effect journal uses the submission as its turn across approval waits.
pub(in crate::app::conversation) async fn complete(
    db: &mut Tx<'_>,
    key: &Encryption,
    call: &EffectCall,
    succeeded: bool,
) -> Result<(), InferenceError> {
    let id = identity(
        key,
        call.turn_id,
        &call.tool_call_id,
        &call.tool_name,
        &call.arguments,
    )?;
    let proposal = json!({"id":id, "name":call.tool_name, "status":"pending"});
    store::settle_deep_tools(
        db,
        call.turn_id,
        proposal,
        if succeeded { "completed" } else { "rejected" },
    )
    .await
    .map_err(|_| InferenceError::Storage)
}

/// A stopped or invalidated approval cannot leave an outstanding proposal.
pub(in crate::app::conversation) async fn reject_pending(
    db: &mut Tx<'_>,
    submission: Uuid,
) -> Result<(), InferenceError> {
    store::settle_deep_tools(db, submission, json!({"status":"pending"}), "rejected")
        .await
        .map_err(|_| InferenceError::Storage)
}

pub(super) async fn require_pending(
    tx: &mut Tx<'_>,
    key: &Encryption,
    call: &EffectCall,
) -> Result<(), InferenceError> {
    let id = identity(
        key,
        call.turn_id,
        &call.tool_call_id,
        &call.tool_name,
        &call.arguments,
    )?;
    let expected = json!([{"id":id, "name":call.tool_name, "status":"pending"}]);
    store::require_deep_tool(tx, call.turn_id, expected)
        .await
        .map_err(|_| InferenceError::Storage)?
        .then_some(())
        .ok_or(InferenceError::Forbidden)
}
