//! Match an SDK callback to the *actual* provider turn. Only a keyed operation
//! ID and a public tool name are projected into the physical call journal.
use super::*;
use crate::app::inference::store::tool_journal;

fn operation(
    key: &Encryption,
    turn: Uuid,
    id: &str,
    name: &str,
    arguments: &Map<String, Value>,
) -> Result<Uuid, InferenceError> {
    let bytes = serde_json::to_vec(&(turn, id, name, arguments)).map_err(|_| STORAGE)?;
    let digest = key.authenticate(b"galaris:work-console:operation:v1", &bytes);
    Ok(Uuid::from_bytes(
        digest[..16].try_into().map_err(|_| STORAGE)?,
    ))
}

fn projection(operation: Uuid, name: &str, status: &str) -> Value {
    json!([{"id":operation,"type":"function","name":name,"status":status}])
}

/// Called before releasing the terminal provider frame. A lost or failed call
/// never authorizes a callback, even if its projection has been persisted.
pub(crate) async fn attest(
    pool: &PgPool,
    key: &Encryption,
    turn: Uuid,
    messages: &[AIMessage],
    tools: &[Value],
) -> Result<(), InferenceError> {
    let mut calls = messages
        .iter()
        .filter(|message| message.tool_call_external_id.is_some());
    let Some(message) = calls.next() else {
        return Ok(());
    };
    if calls.next().is_some() {
        return Err(DENIED);
    }
    let id = message.tool_call_external_id.as_deref().ok_or(DENIED)?;
    let name = message.tool_name.as_deref().ok_or(DENIED)?;
    let arguments = proposal_arguments(message, tools)?;
    let op = operation(key, turn, id, name, &arguments)?;
    tool_journal::attest(pool, turn, projection(op, name, "pending")).await
}

/// The SDK can convert a numeric string before the callback. Use only the
/// server's authenticated declarations, leaving the provider transcript intact.
pub(crate) fn proposal_arguments(
    message: &AIMessage,
    tools: &[Value],
) -> Result<Map<String, Value>, InferenceError> {
    let name = message.tool_name.as_deref().ok_or(DENIED)?;
    let entry = tools
        .iter()
        .find(|entry| {
            entry["name"].as_str().and_then(WorkTool::from_wire_name)
                .is_some_and(|tool| tool.name() == name)
        })
        .ok_or(DENIED)?;
    let mut arguments = message.tool_arguments.clone().ok_or(DENIED)?;
    crate::app::mcp::arguments::normalize(&entry["input_schema"], &mut arguments);
    Ok(arguments)
}

impl WorkTools {
    pub(super) async fn live_inference(&self, tx: &mut Tx<'_>) -> Result<Uuid, InferenceError> {
        tool_journal::lock_inference(
            tx, self.attempt, self.claim.attempt_id, self.claim.work_id,
            self.lease, self.claim.run_id,
        )
        .await
    }

    pub(super) async fn physical_call(
        &self,
        tx: &mut Tx<'_>,
        id: String,
        definition: &Definition,
        mut arguments: Map<String, Value>,
    ) -> Result<EffectCall, InferenceError> {
        // Detached gateway calls have no worker lease of their own. Their
        // immutable request event links them to the signed parent attempt.
        let (turn, tools, settled) = tool_journal::lock_latest_call(
            tx, self.claim.work_id, self.claim.attempt_id, self.claim.run_id,
            self.claim.agent_id, self.attempt,
        )
        .await?;
        crate::app::mcp::arguments::normalize(&definition.schema, &mut arguments);
        let operation_id = operation(&self.key, turn, &id, &definition.name, &arguments)?;
        if !settled || tools != projection(operation_id, &definition.name, "pending") {
            return Err(DENIED);
        }
        Ok(EffectCall {
            operation_id,
            turn_id: turn,
            tool_call_id: id,
            tool_name: definition.name.clone(),
            arguments,
            policy: definition.policy,
        })
    }
}

pub(super) fn proposed(key: &Encryption, call: &EffectCall, input: &Map<String, Value>) -> bool {
    operation(key, call.turn_id, &call.tool_call_id, &call.tool_name, input)
        .is_ok_and(|id| id == call.operation_id)
}

pub(crate) async fn complete(
    tx: &mut Tx<'_>,
    call: &EffectCall,
    rejected: bool,
) -> Result<(), InferenceError> {
    let status = if rejected { "rejected" } else { "completed" };
    tool_journal::complete(
        tx,
        call.turn_id,
        projection(call.operation_id, &call.tool_name, "pending"),
        projection(call.operation_id, &call.tool_name, status),
    )
    .await
}
