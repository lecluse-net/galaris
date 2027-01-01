//! Live decisions for native calls. The authenticated journal, domain effect
//! and receipt are finalized in the same transaction.
use super::*;
use crate::app::services::team_directory::approval::native as approvals;
use serde_json::json;

pub(crate) const REFUSED: &str = "Action declined or approval expired. Do not retry this request.";
const DENIED: InferenceError = InferenceError::Forbidden;

fn target<'a>(binding: &'a Binding, call: &EffectCall) -> approvals::Target<'a> {
    approvals::Target {
        operation: call.operation_id,
        agent: binding.agent,
        service: binding.service,
        connection: binding.connection,
        name: &binding.name,
    }
}

pub(crate) fn required(context: &Context, binding: &Binding) -> bool {
    // Work operations with a durable proposal must keep their checkpoint,
    // including the original account proof, across a worker restart.
    binding.ask && (!matches!(context, Context::Work { .. })
        || crate::app::services::team_directory::approval::Action::from_name(&binding.name).is_none())
}

fn signature(
    key: &Encryption,
    binding: &Binding,
    call: &EffectCall,
) -> Result<String, InferenceError> {
    let mut value = json!([binding, call]);
    value.sort_all_objects();
    Ok(hex::encode(key.authenticate(
        b"conversation-tool/v1:",
        &serde_json::to_vec(&value).map_err(|_| DENIED)?,
    )))
}

// Only fixed selectors and field names belong in an approval preview. Keep
// free text and the rest of the proposal inside the sealed worker turn.
fn target_id(call: &EffectCall, field: &str) -> Option<i64> {
    call.arguments.get(field)?.as_i64()
}

pub(crate) fn work_target(call: &EffectCall) -> String {
    let mut parts = Vec::new();
    for (field, label) in [
        ("id", "item"),
        ("agent_id", "agent"),
        ("team_id", "team"),
        ("project_id", "project"),
        ("connection_id", "connection"),
    ] {
        if let Some(id) = target_id(call, field) {
            parts.push(format!("{label} #{id}"));
        }
    }
    if matches!(
        call.tool_name.as_str(),
        "team_list" | "team_members" | "agent_list"
    ) {
        let offset = target_id(call, "offset").unwrap_or(0);
        let limit = target_id(call, "limit").unwrap_or(50);
        parts.push(format!("offset {offset}, limit {limit}"));
    }
    // Distinguish private targets using the existing public operation
    // reference, never a hash of the input or a provider-controlled ID.
    let public = parts.len();
    for field in [
        "search", "team_name", "path", "url", "query", "message_ref", "params", "fields",
    ] {
        if call.arguments.contains_key(field) {
            parts.push(format!("{field} redacted"));
        }
    }
    if parts.is_empty() || parts.len() != public {
        parts.push(format!("operation #{}", &call.operation_id.simple().to_string()[..8]));
    }
    parts.join(" · ")
}

pub(crate) async fn request(
    tx: &mut Tx<'_>,
    context: &Context,
    key: &Encryption,
    binding: &Binding,
    call: &EffectCall,
) -> Result<(), InferenceError> {
    let scope = scope(context)?;
    if !required(context, binding) {
        return Err(DENIED);
    }
    let (owner, version) = approvals::lock_owner(tx, binding.agent).await?;
    let (definition, _) = Box::pin(admit(tx, context, binding, call)).await?;
    let args = Value::Object(call.arguments.clone());
    if !jsonschema::validator_for(&definition.schema)
        .map_err(|_| InferenceError::Storage)?
        .is_valid(&args)
    {
        return Err(InferenceError::InvalidRequest(INVALID_TOOL_ARGUMENTS));
    }
    let service = binding.service.ok_or(DENIED)?;
    let connection = binding.connection.ok_or(DENIED)?;
    let code = crate::app::services::management_read::lock_code(tx, service)
        .await
        .map_err(|_| InferenceError::Storage)?
        .ok_or(DENIED)?;
    let tool = caps::for_configuration(&code, false)
        .find(|t| t.name == binding.name)
        .ok_or(DENIED)?;
    let policy = caps::policy(tx, service, connection, tool.capability()).await?;
    let fingerprint = signature(key, binding, call)?;
    if policy.effective_state != crate::app::connection::capabilities::State::Ask {
        return Err(DENIED);
    }
    let operation =
        hex::encode(key.authenticate(b"conversation-operation/v1:", call.operation_id.as_bytes()));
    // Only the target and field names belong in chat history. Keep free text
    // and the rest of the proposal inside the sealed worker turn.
    let fields = args
        .get("fields")
        .and_then(Value::as_object)
        .unwrap_or(&call.arguments);
    let mut preview = fields.keys().cloned().collect::<Vec<_>>().join(", ");
    if let Some(id) = target_id(call, "id") {
        preview = format!("#{id} · {preview}");
    }
    let config = hex::encode(
        key.authenticate(
            b"conversation-review/v1:",
            json!([
                scope,
                owner,
                version,
                service,
                connection,
                binding.name,
                preview,
                fingerprint
            ])
            .to_string()
            .as_bytes(),
        ),
    );
    let proposal = approvals::Proposal {
        operation_key: operation,
        owner,
        version,
        context: scope,
        fingerprint,
        configuration: config,
        source: policy.policy_source(),
        preview,
    };
    target(binding, call).request(tx, proposal).await
}

pub(crate) async fn authorized(
    tx: &mut Tx<'_>,
    context: &Context,
    key: &Encryption,
    binding: &Binding,
    call: &EffectCall,
) -> Result<bool, InferenceError> {
    if !required(context, binding) {
        return Err(DENIED);
    }
    if remembered_refusal(tx, context, key, binding, call).await? {
        return Ok(false);
    }
    Box::pin(verify(tx, context, binding, call)).await?;
    let fingerprint = signature(key, binding, call)?;
    if target(binding, call).lock_approved(tx, scope(context)?, fingerprint).await? {
        return Ok(true);
    }
    if verify_result(tx, key, binding, call, &json!(REFUSED)).await? {
        Ok(false)
    } else {
        Err(DENIED)
    }
}

pub(crate) async fn execute(
    tx: &mut Tx<'_>,
    context: &Context,
    key: &Encryption,
    binding: &Binding,
    call: &EffectCall,
) -> Result<Outcome, InferenceError> {
    if !matches!(context, Context::Conversation { .. }) && !required(context, binding) {
        return Err(DENIED);
    }
    if binding.ask && !authorized(tx, context, key, binding, call).await? {
        return Ok(Outcome::Rejected(json!(REFUSED)));
    }
    let outcome = match call.tool_name.as_str() {
        "document_show" => Box::pin(display_document(tx, context, binding, call)).await?,
        "process_respond" => Box::pin(respond_to_process(tx, context, binding, call)).await?,
        "process_start_conversation" => {
            let inputs = Box::pin(prepare_inputs(tx, context, binding, call)).await?;
            Outcome::Completed(Box::pin(inputs.start(tx)).await?)
        }
        _ => Box::pin(invoke_admitted(tx, context, binding, call, Some(key))).await?,
    };
    if binding.ask {
        finish(tx, key, call, &outcome).await?;
    }
    Ok(outcome)
}

pub(crate) async fn finish(
    tx: &mut Tx<'_>,
    key: &Encryption,
    call: &EffectCall,
    outcome: &Outcome,
) -> Result<(), InferenceError> {
    let (completed, result) = match outcome {
        Outcome::Completed(value) | Outcome::Observed(value, _) => (true, value),
        Outcome::Rejected(value) => (false, value),
        Outcome::WaitingForInput(_) | Outcome::ApprovalRequired(_) => return Err(DENIED),
    };
    approvals::finish(tx, call.operation_id, completed, key.encrypt(&result.to_string())).await
}

fn scope(context: &Context) -> Result<String, InferenceError> {
    Ok(match context {
        Context::Conversation { claim, .. } => format!("conversation:{}:{}", claim.round_id, claim.attempt_id),
        Context::Work { claim, .. } => format!("native-work:{}:{}", claim.work_id, claim.attempt_id),
        Context::Deep { claim, .. } => format!("native-deep:{}:{}", claim.session_id, claim.submission_id),
    })
}

// A permanent denial removes the tool from the catalogue. Only its signed
// refusal can still be returned, never data or an executable permit.
pub(super) async fn remembered_refusal(
    tx: &mut Tx<'_>, context: &Context, key: &Encryption, binding: &Binding, call: &EffectCall,
) -> Result<bool, InferenceError> {
    let denied = approvals::remembered_refusal(
        tx, call.operation_id, scope(context)?, signature(key, binding, call)?,
    )
    .await?;
    if denied && context.lock(tx).await?.identity != (binding.agent, binding.run) {
        return Err(DENIED);
    }
    Ok(denied)
}

pub(super) async fn remembered_grant(
    tx: &mut Tx<'_>, context: &Context, binding: &Binding, call: &EffectCall,
) -> Result<bool, InferenceError> {
    target(binding, call).remembered_grant(tx, scope(context)?).await
}

pub(super) async fn verify_result(
    tx: &mut Tx<'_>,
    key: &Encryption,
    binding: &Binding,
    call: &EffectCall,
    result: &Value,
) -> Result<bool, InferenceError> {
    let (status, receipt) = target(binding, call)
        .lock_receipt(tx, signature(key, binding, call)?)
        .await?;
    match status.as_str() {
        "denied" | "expired" | "invalidated" if result.as_str() == Some(REFUSED) => Ok(true),
        "completed" | "failed" => {
            let plain = key.decrypt(&receipt.ok_or(DENIED)?).map_err(|_| DENIED)?;
            if serde_json::from_str::<Value>(&plain).map_err(|_| DENIED)? != *result {
                return Err(DENIED);
            }
            Ok(false)
        }
        _ => Err(DENIED),
    }
}
