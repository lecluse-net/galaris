//! Public accounting for Claude directory reads. Only the encrypted checkpoint
//! owns the arguments, result and provider ID. This projection grants no access.
use super::*;
pub(in crate::app::conversation) use crate::app::inference::store::DeepToolOutcome;
use crate::app::{inference::contracts::AIMessage, inference::store};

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
    declarations: &[Value],
) -> Result<(), InferenceError> {
    let denied = InferenceError::Forbidden;
    let mut tools = Vec::new();
    for message in messages {
        let Some(provider_id) = message.tool_call_external_id.as_deref() else {
            continue;
        };
        let name = message.tool_name.as_deref().ok_or(denied)?;
        let arguments = crate::app::conversation::mcp_port::native::console::work::proposal_arguments(
            message,
            declarations,
        )?;
        let id = identity(key, submission, provider_id, name, &arguments)?;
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
    outcome: DeepToolOutcome,
) -> Result<(), InferenceError> {
    // The directory approval checkpoint keeps the SDK input for transcript
    // replay. Only its journal identity uses the declared scalar types.
    let read = DirectoryRead::from_name(&call.tool_name).ok_or(InferenceError::Forbidden)?;
    let mut typed = call.clone();
    typed.arguments = read.normalized(typed.arguments);
    Proposal::new(key, &typed)?.complete(db, outcome).await
}

/// Keep the approved identity of the provider proposal across external I/O.
pub(super) struct Proposal {
    submission: Uuid,
    id: Uuid,
    name: String,
}

impl Proposal {
    pub(super) fn new(key: &Encryption, call: &EffectCall) -> Result<Self, InferenceError> {
        Ok(Self {
            submission: call.turn_id,
            id: identity(
                key,
                call.turn_id,
                &call.tool_call_id,
                &call.tool_name,
                &call.arguments,
            )?,
            name: call.tool_name.clone(),
        })
    }

    fn pending(&self) -> Value {
        json!({"id":self.id, "name":self.name, "status":"pending"})
    }

    pub(super) async fn require_pending(&self, tx: &mut Tx<'_>) -> Result<(), InferenceError> {
        store::require_deep_tool(tx, self.submission, json!([self.pending()]))
            .await
            .map_err(|_| InferenceError::Storage)?
            .then_some(())
            .ok_or(InferenceError::Forbidden)
    }

    pub(super) async fn complete(
        &self,
        db: &mut Tx<'_>,
        outcome: DeepToolOutcome,
    ) -> Result<(), InferenceError> {
        store::settle_deep_tools(
            db,
            self.submission,
            self.pending(),
            outcome,
        )
        .await
        .map_err(|_| InferenceError::Storage)
    }
}

/// A stopped or invalidated approval cannot leave an outstanding proposal.
pub(in crate::app::conversation) async fn reject_pending(
    db: &mut Tx<'_>,
    submission: Uuid,
) -> Result<(), InferenceError> {
    store::settle_deep_tools(db, submission, json!({"status":"pending"}), DeepToolOutcome::Declined)
        .await
        .map_err(|_| InferenceError::Storage)
}
