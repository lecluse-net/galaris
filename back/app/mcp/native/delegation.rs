use super::*;
use crate::app::llm::store::InferenceStore;
use crate::app::work::{native_text::delegation, progress};
use sqlx::Acquire;

pub(super) fn message_schema() -> Value {
    serde_json::json!({"type":"object","additionalProperties":false,
    "required":["user","message","wait_for_reply"],
    "properties":{
        "user":{"type":"string","pattern":"^agent:[0-9]{1,10}$"},
        "message":{"type":"string","minLength":1,"maxLength":100000},
        "service_code":{"type":"string","enum":["chat"]},
        "channel":{"type":"string","enum":["internal"]},
        "wait_for_reply":{"type":"boolean","enum":[true]}
    }})
}

pub(super) async fn source(
    tx: &mut Tx<'_>,
    context: &Context,
    dialogue: bool,
) -> Result<(i32, i32, [u8; 32]), InferenceError> {
    // The SDK catalogue is fixed for the turn. Whether the preceding
    // calls still permit delegation is checked again inside invoke.
    let (claim, _) = context.work()?;
    let catalogue = claim.driver == crate::app::work::inference::WorkDriver::ClaudeEmbedded;
    check_source(tx, context, dialogue, catalogue).await
}

async fn check_source(
    tx: &mut Tx<'_>,
    context: &Context,
    dialogue: bool,
    catalogue: bool,
) -> Result<(i32, i32, [u8; 32]), InferenceError> {
    let (claim, lease) = context.work()?;
    let user = progress::control::actor(tx, claim, *lease).await?;
    if crate::app::work::inference::tool_effects::personal_reader(tx, claim.agent_id, claim.work_id)
        .await
        .map_err(|_| InferenceError::Storage)?
        != Some(user)
        && !delegation::chat_source(tx, claim.work_id, claim.attempt_id, user).await?
    {
        return Err(InferenceError::Forbidden);
    }
    let valid = sqlx::query_scalar::<_, bool>(
        "SELECT true FROM public.work_attempts a
        JOIN public.work w ON w.id=a.work_id AND w.lease_token=a.lease_token
        WHERE a.work_id=$1 AND a.id=$2 AND a.lease_token=$3 AND a.attempt_number=2
        AND a.data ? 'native_text'
        AND (a.data->'native_exec_forced'='true' OR a.data ? 'native_chat_work_link'
          OR (NOT (a.data ?| ARRAY['native_exec_forced','native_retry_of','native_text_only'])
           AND w.data#>'{execution_scope,grants}'='[]'
           AND w.dispatch_result @> '{\"success\":true,\"driver_code\":\"internal\",\"decision\":{\"route\":\"EXEC\",\"organization\":\"direct\"}}'
           AND w.dispatch_result#>'{decision,effort}'=to_jsonb(w.effort)
           AND a.data#>'{agent_run,execution_inference_id}'=a.data#>'{native_text,inference_id}'
           AND EXISTS (SELECT FROM public.work_attempts d WHERE d.work_id=w.id AND d.attempt_number=1
                AND d.worker_id=a.worker_id AND d.phase='CREATE' AND d.status='SUCCESS'
                AND d.finished_at IS NOT NULL AND NOT d.retryable
                AND d.data#>'{native_text,inference_id}'=w.dispatch_result#>'{decision_inference,inference_id}'
                AND to_jsonb(d.id)=w.dispatch_result#>'{decision_inference,attempt_id}'
                AND (w.effort='high' OR d.data#>'{native_text,dispatch,executor_claim}'=a.data#>'{native_text,claim}'
                     OR (a.data#>>'{native_text,claim,driver}'='claude_embedded'
                          AND d.data#>>'{native_text,dispatch,executor_claim,driver}'='internal'
                          AND jsonb_set(d.data#>'{native_text,dispatch,executor_claim}','{driver}',to_jsonb('claude_embedded'::text))
                             =a.data#>'{native_text,claim}'))
                FOR SHARE OF d)))
        AND NOT(a.data ?| ARRAY['call_recovery','native_pending_effect'])
        AND ($5 OR (NOT(a.data ?| ARRAY['native_wait','native_mutations'])
        AND (NOT (a.data ? 'native_tools') OR (
          jsonb_typeof(a.data#>'{native_tools,effects}')='array'
          AND NOT EXISTS(SELECT FROM jsonb_array_elements(CASE WHEN jsonb_typeof(a.data#>'{native_tools,effects}')='array'
              THEN a.data#>'{native_tools,effects}' ELSE '[]' END) e
             WHERE NOT COALESCE(e->>'tool_name' IN ('agent_list','agent_get','team_list','team_members')
                  AND e->>'policy'='read' AND e->>'rejected'='false' AND e->>'request_id' IS NULL,false))))))
        AND w.data->>'organization'='direct' AND NOT w.ai AND NOT w.auto_approve
        AND w.topic_id IS NULL AND w.contact_memory_item_id IS NULL AND w.agent_id=$4
        AND NOT EXISTS(SELECT FROM public.work c WHERE c.parent_id=w.id OR c.source_work_id=w.id)
        FOR SHARE OF a,w",
    )
    .bind(claim.work_id)
    .bind(claim.attempt_id)
    .bind(lease)
    .bind(claim.agent_id)
    .bind(catalogue)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|_| InferenceError::Storage)?;
    if valid != Some(true) {
        return Err(InferenceError::Forbidden);
    }
    let (service, connection, scope) = if dialogue {
        let account = caps::dialogue_account(tx, claim.agent_id, true).await?;
        if !sqlx::query_scalar::<_, bool>(
            "SELECT messenger_connection_id IS NULL OR messenger_connection_id=$2
             FROM public.work WHERE id=$1 FOR SHARE",
        )
        .bind(claim.work_id)
        .bind(account.1)
        .fetch_one(&mut **tx)
        .await
        .map_err(|_| InferenceError::Storage)?
        {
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
    if claim.driver == crate::app::work::inference::WorkDriver::ClaudeEmbedded {
        check_source(tx, context, is_peer(call), false).await?;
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
                crate::app::work::LaunchError::Storage(_)
                | crate::app::work::LaunchError::Inference(InferenceError::Storage) => {
                    Err(InferenceError::Storage)
                }
                _ => Err(InferenceError::InvalidRequest(
                    "Peer Work unavailable or invalid objective",
                )),
            }
        }
    }
}
