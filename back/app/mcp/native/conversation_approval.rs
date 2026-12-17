//! Live decisions for native calls. The authenticated journal, domain effect
//! and receipt are finalized in the same transaction.
use super::*;
use crate::app::services::team_directory::approval::lock_approval_owner;
use serde_json::json;

pub(crate) const REFUSED: &str = "Action declined or approval expired. Do not retry this request.";
const DENIED: InferenceError = InferenceError::Forbidden;
fn storage(_: sqlx::Error) -> InferenceError {
    InferenceError::Storage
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
    lock_approval_owner(tx, binding.agent).await?;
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
    let (code,owner,version):(String,i32,i32) = sqlx::query_as(
        "SELECT s.code,a.user_id,a.authorization_version FROM agents a JOIN services s ON s.id=$2 WHERE a.id=$1")
        .bind(binding.agent).bind(service).fetch_one(&mut **tx).await.map_err(storage)?;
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
    let inserted = sqlx::query(
        "INSERT INTO service_action_authorizations(id,operation_key,agent_id,approver_user_id,
            service_id,connection_id,source,capability_kind,capability_name,runtime,context_key,
            fingerprint,configuration_fingerprint,policy_source,mode,status,policy_version,
            preview,notification_due_at,expires_at)
         SELECT $1,$2,$3,$4,$5,$6,'mcp','tool',$7,'internal',$8,$9,$10,$11,'ask','pending',$12,
            $13,clock_timestamp(),clock_timestamp()+interval '5 minutes'
         WHERE (SELECT count(*) FROM service_action_authorizations WHERE agent_id=$3 AND status=ANY($14))<50
           AND (SELECT count(*) FROM service_action_authorizations WHERE approver_user_id=$4 AND status=ANY($14))<200")
        .bind(call.operation_id).bind(operation).bind(binding.agent).bind(owner).bind(service).bind(connection)
        .bind(&binding.name).bind(scope).bind(fingerprint).bind(config).bind(policy.policy_source())
        .bind(version).bind(preview).bind(&["pending","approved","executing","outcome_unknown"][..])
        .execute(&mut **tx).await.map_err(storage)?;
    if inserted.rows_affected() != 1 {
        return Err(InferenceError::BudgetExhausted);
    }
    Ok(())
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
    let approved = sqlx::query_scalar::<_, bool>(
        "SELECT true FROM service_action_authorizations r JOIN agents a ON a.id=r.agent_id
         WHERE r.id=$1 AND r.fingerprint=$2 AND r.status='approved'
           AND r.decision_source='human' AND r.decided_at IS NOT NULL AND r.claimed_at IS NULL
           AND r.expires_at>clock_timestamp() AND r.agent_id=a.id AND r.agent_id=$3
           AND a.authorization_version=r.policy_version AND a.user_id=r.approver_user_id
           AND r.connection_id=$4 AND r.service_id=$5 AND r.capability_name=$6 AND r.context_key=$7
           FOR UPDATE OF r",
    )
    .bind(call.operation_id)
    .bind(&fingerprint)
    .bind(binding.agent)
    .bind(binding.connection)
    .bind(binding.service)
    .bind(&binding.name)
    .bind(scope(context)?)
    .fetch_optional(&mut **tx)
    .await
    .map_err(storage)?;
    if approved.is_some() {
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
    let (status, result) = match outcome {
        Outcome::Completed(value) => ("completed", value),
        Outcome::Rejected(value) => ("failed", value),
        Outcome::ApprovalRequired(_) => return Err(DENIED),
    };
    sqlx::query("UPDATE service_action_authorizations SET status=$2,claimed_at=clock_timestamp(),finished_at=clock_timestamp(),
        encrypted_receipt=$3 WHERE id=$1 AND status='approved' AND claimed_at IS NULL RETURNING id")
        .bind(call.operation_id).bind(status).bind(key.encrypt(&result.to_string()))
        .fetch_one(&mut **tx).await.map_err(storage)?;
    Ok(())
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
    let denied = sqlx::query_scalar::<_, bool>(
        "SELECT true FROM service_action_authorizations WHERE id=$1 AND context_key=$2
         AND fingerprint=$3 AND mode='disabled' AND status='denied' AND decision_source='human'")
        .bind(call.operation_id).bind(scope(context)?).bind(signature(key, binding, call)?)
        .fetch_optional(&mut **tx).await.map_err(storage)?.is_some();
    if denied && context.lock(tx).await?.identity != (binding.agent, binding.run) {
        return Err(DENIED);
    }
    Ok(denied)
}

pub(super) async fn remembered_grant(
    tx: &mut Tx<'_>, context: &Context, binding: &Binding, call: &EffectCall,
) -> Result<bool, InferenceError> {
    sqlx::query_scalar::<_, bool>(
        "SELECT true FROM service_action_authorizations WHERE id=$1 AND context_key=$2
         AND connection_id=$3 AND service_id=$4 AND agent_id=$5 AND capability_name=$6
         AND policy_source='connection' AND mode='enabled' AND decision_source='human'
         AND status IN ('approved','completed','failed')")
        .bind(call.operation_id).bind(scope(context)?).bind(binding.connection)
        .bind(binding.service).bind(binding.agent).bind(&binding.name)
        .fetch_optional(&mut **tx).await.map_err(storage).map(|row| row.is_some())
}

pub(super) async fn verify_result(
    tx: &mut Tx<'_>,
    key: &Encryption,
    binding: &Binding,
    call: &EffectCall,
    result: &Value,
) -> Result<bool, InferenceError> {
    let (status, receipt): (String, Option<String>) = sqlx::query_as(
        "SELECT status,encrypted_receipt FROM service_action_authorizations
         WHERE id=$1 AND fingerprint=$2 AND agent_id=$3 AND capability_name=$4 AND connection_id=$5
           AND service_id=$6 AND context_key LIKE ANY(ARRAY['conversation:%','native-work:%','native-deep:%']) FOR SHARE",
    )
    .bind(call.operation_id)
    .bind(signature(key, binding, call)?)
    .bind(binding.agent)
    .bind(&binding.name)
    .bind(binding.connection)
    .bind(binding.service)
    .fetch_optional(&mut **tx)
    .await
    .map_err(storage)?
    .ok_or(DENIED)?;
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
