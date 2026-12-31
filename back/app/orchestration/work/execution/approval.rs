//! An approval references exactly one encrypted tool proposal and the still
//! active Work operation. No model or client payload supplies this identity.
use super::checkpoint::{self, Kind};
use crate::{
    app::{
        orchestration::checkpoint::effects::EffectCall, inference::contracts::InferenceError,
        mcp::native::Binding,
        orchestration::work::inference::{WorkClaim, authorize_work},
    },
    core::crypto::Encryption,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

/// Work checks a waiting tool under the Work and attempt locks before
/// reading the manager and agent. Take the same locks first for a Chat
/// answer. This lookup grants nothing. The caller still verifies the live
/// session and room, and waiting_tool verifies the sealed request.
pub(crate) async fn lock_chat_approval(
    tx: &mut Transaction<'_, Postgres>,
    room: Uuid,
    interaction: Uuid,
    reviewer: i32,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "SELECT w.id FROM public.messenger_interactions i
         JOIN public.service_action_authorizations r ON r.interaction_id=i.id
           AND r.agent_id=i.agent_id AND r.approver_user_id=$3 AND r.status='pending'
         JOIN public.work w ON w.agent_id=r.agent_id AND w.id=CASE
           WHEN r.context_key LIKE 'work:%' AND pg_input_is_valid(substr(r.context_key,6),'uuid')
           THEN substr(r.context_key,6)::uuid END
         JOIN public.work_attempts a ON a.work_id=w.id AND a.attempt_number=w.attempt_count
           AND a.data#>'{native_wait,request_id}'=to_jsonb(r.id)
         WHERE i.id=$2 AND i.room_id=$1::uuid::text AND i.user_id='user:'||$3::integer::text
           AND i.kind='tool_action_authorization' AND i.status='PENDING'
         FOR NO KEY UPDATE OF w,a",
    )
    .bind(room)
    .bind(interaction)
    .bind(reviewer)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// A Work can outlive the round that created it. Only use its internal Chat
/// binding for the original requester. Messenger verifies the audience again.
pub(crate) async fn approval_room(
    tx: &mut Transaction<'_, Postgres>,
    work: Uuid,
    agent: i32,
    reviewer: i32,
) -> Result<Option<Uuid>, InferenceError> {
    sqlx::query_scalar(
        "SELECT r.id FROM public.work w
         JOIN public.messenger_rooms r ON r.connection_id=w.messenger_connection_id
           AND r.id::text=w.message_group_id AND r.deleted_at IS NULL
         WHERE w.id=$1 AND w.agent_id=$2 AND w.requester_user_id=$3 AND w.deleted_at IS NULL
           AND w.message_platform='internal' AND (w.messenger_message_id IS NULL OR EXISTS (
             SELECT FROM public.messenger_messages m WHERE m.id=w.messenger_message_id
               AND m.messenger_room_id=r.id AND m.connection_id=r.connection_id))
         FOR UPDATE OF r",
    )
    .bind(work)
    .bind(agent)
    .bind(reviewer)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|_| InferenceError::Storage)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct WaitingTool {
    pub claim: WorkClaim,
    pub lease_token: Uuid,
    pub inference_id: Uuid,
    pub request_id: Uuid,
    pub requester: i32,
    pub binding: Binding,
    pub call: EffectCall,
    pub continuation: Value,
}

pub(crate) async fn waiting_tool(
    tx: &mut Transaction<'_, Postgres>,
    encryption: &Encryption,
    work_id: Uuid,
    request_id: Uuid,
    for_update: bool,
) -> Result<Option<WaitingTool>, InferenceError> {
    let mut query = String::from(
        "SELECT a.data->'native_wait',a.id,a.lease_token,w.status='DISPATCH',w.agent_id,w.requester_user_id
         FROM public.work w JOIN public.work_attempts a ON a.work_id=w.id
         WHERE w.id=$1 AND NOT w.cancel_requested AND w.deleted_at IS NULL
           AND ((w.status='EXEC' AND NOT w.paused AND w.lease_expires_at>clock_timestamp()
             AND a.status='CLAIMED' AND a.finished_at IS NULL AND a.lease_token=w.lease_token)
            OR (w.status='DISPATCH' AND w.paused AND w.lease_token IS NULL
             AND a.status='WAITING_APPROVAL' AND a.finished_at IS NOT NULL
             AND w.data#>'{native_retry,previous_attempt}'=to_jsonb(a.id)
             AND w.data->'pause_reasons' ? 'approval' AND w.data->'authorization_requests'=jsonb_build_array($2::uuid)
             AND EXISTS (SELECT FROM public.agents g JOIN public.users u ON u.id=w.requester_user_id
                 WHERE g.id=w.agent_id AND g.deleted_at IS NULL AND u.is_active)))
           AND a.attempt_number=w.attempt_count
           AND a.data#>'{native_wait,request_id}'=to_jsonb($2::uuid)",
    );
    if for_update {
        query.push_str(" FOR NO KEY UPDATE OF w,a");
    }
    let Some((waiting, attempt_id, lease_token, parked, agent, requester)) =
        sqlx::query_as::<_, (Value, Uuid, Uuid, bool, i32, i32)>(sqlx::AssertSqlSafe(query.as_str()))
            .bind(work_id)
            .bind(request_id)
            .fetch_optional(&mut **tx)
            .await
            .map_err(|_| InferenceError::Storage)?
    else {
        return Ok(None);
    };
    let waiting = checkpoint::read(tx, work_id, attempt_id, Kind::Wait, &waiting).await?;
    let record = encryption
        .decrypt(waiting["record"].as_str().ok_or(InferenceError::Forbidden)?)
        .map_err(|_| InferenceError::Storage)?;
    let held: WaitingTool = serde_json::from_str(&record).map_err(|_| InferenceError::Storage)?;
    if held.claim.work_id != work_id
        || held.claim.attempt_id != attempt_id
        || held.lease_token != lease_token
        || held.request_id != request_id
    {
        return Err(InferenceError::Forbidden);
    }
    if parked {
        if held.claim.agent_id != agent || held.requester != requester {
            return Err(InferenceError::Forbidden);
        }
        return Ok(Some(held));
    }
    let active = authorize_work(tx, &held.claim).await?;
    if active.lease_token != lease_token || active.requester_user_id != Some(held.requester) {
        return Err(InferenceError::Forbidden);
    }
    Ok(Some(held))
}

pub(crate) async fn parked_tool(
    tx: &mut Transaction<'_, Postgres>,
    encryption: &Encryption,
    work_id: Uuid,
    request_id: Uuid,
    for_update: bool,
) -> Result<Option<(WorkClaim, i32, Binding, EffectCall)>, InferenceError> {
    if let Some(held) = waiting_tool(tx, encryption, work_id, request_id, for_update).await? {
        return Ok(Some((held.claim, held.requester, held.binding, held.call)));
    }
    crate::app::orchestration::work::inference::process_operation::parked(tx, encryption, work_id, request_id)
        .await
}

use crate::app::mcp::native::ToolReceipt;

/// A worker may have finished the physical request before access was
/// withdrawn. Recheck the sealed evidence at the Work publication boundary.
pub(crate) async fn verify_publication(
    tx: &mut Transaction<'_, Postgres>,
    claim: &WorkClaim,
    lease_token: Uuid,
    proof: Option<&Value>,
    catalogue: Option<&Value>,
    key: Option<&Encryption>,
) -> Result<(), InferenceError> {
    if catalogue.is_none() && proof.is_none() {
        return Ok(());
    }
    let key = key.ok_or(InferenceError::Forbidden)?;
    let context = crate::app::mcp::native::Context::Work {
        claim: claim.clone(),
        lease_token,
    };
    if let Some(record) = catalogue {
        let text = key
            .decrypt(record.as_str().ok_or(InferenceError::Forbidden)?)
            .map_err(|_| InferenceError::Forbidden)?;
        let (work, attempt, run, bindings): (Uuid, Uuid, Uuid, Vec<Binding>) =
            serde_json::from_str(&text).map_err(|_| InferenceError::Forbidden)?;
        if (work, attempt, run) != (claim.work_id, claim.attempt_id, claim.run_id)
            || bindings.is_empty()
        {
            return Err(InferenceError::Forbidden);
        }
        crate::app::mcp::native::verify_sensitive_context(tx, &context, &bindings).await?;
    }
    let Some(proof) = proof else { return Ok(()) };
    verified_tools(tx, claim, &context, proof, key).await.map(drop)
}

pub(crate) async fn verified_tools(
    tx: &mut Transaction<'_, Postgres>,
    claim: &WorkClaim,
    context: &crate::app::mcp::native::Context,
    proof: &Value,
    key: &Encryption,
) -> Result<Vec<ToolReceipt>, InferenceError> {
    let receipts =
        checkpoint::open_tools(tx, claim.work_id, claim.attempt_id, claim.run_id, proof, key).await?;
    for receipt in receipts.iter() {
        Box::pin(receipt.verify(tx, context, key)).await?;
    }
    Ok(receipts)
}

/// Only a standalone forced EXEC has a domain scheduler that can re-admit the
/// frozen model request after an approval. Keep other sources on their own
/// supervisor until those schedulers can safely transfer their claim.
pub(crate) async fn suspend_for_tool(
    tx: &mut Transaction<'_, Postgres>,
    inference: Uuid,
    wait: crate::app::inference::work_calls::ToolWait,
    authority: &crate::app::inference::store::InferenceAuthority,
) -> Result<bool, InferenceError> {
    use crate::app::inference::work_calls::ToolWait;
    let input=matches!(&wait,ToolWait::Input(_));
    let (request, child) = match wait {
        ToolWait::Input(id)=>(id,false),
        ToolWait::Approval(id) => (id, false),
        ToolWait::Child(id) => (id, true),
    };
    if authority.source_kind.as_deref() != Some("work") {
        return Ok(false);
    }
    let proof: super::WorkInferenceProof = serde_json::from_value(
        authority
            .origin_claim
            .clone()
            .ok_or(InferenceError::Forbidden)?,
    )
    .map_err(|_| InferenceError::Forbidden)?;
    if proof.inference_id != inference || !proof.step.is_execute() {
        return Err(InferenceError::Forbidden);
    }
    let claim = &proof.claim;
    let active = authorize_work(tx, claim).await?;
    if active.lease_token != proof.lease_token {
        return Err(InferenceError::Forbidden);
    }
    let candidate=sqlx::query_as::<_,(i32,String,f64,Option<String>)>(
        "SELECT w.requester_user_id,w.objective,COALESCE((SELECT sum(c.cost)::float8 FROM public.llm_calls c
            WHERE c.work_attempt_id=a.id AND c.work_id=w.id),0.0),a.data#>>'{native_tools,effects,-1,tool_name}'
         FROM public.work w JOIN public.work_attempts a ON a.work_id=w.id AND a.lease_token=w.lease_token
         WHERE w.id=$1 AND a.id=$2 AND a.attempt_number=w.attempt_count AND a.phase='DISPATCH'
           AND w.lease_owner=$3 AND a.worker_id=$3
           AND w.parent_id IS NULL AND (w.goal_id IS NULL OR ($6 AND w.ai AND w.data ? 'native_goal_admission' AND w.attempt_count=2))
             AND (w.source_work_id IS NULL OR ($6 AND w.ai AND w.data->'native_process_activity'='true'))
           AND w.data->>'organization'='direct'
           AND ((a.data->'native_exec_forced'='true' AND w.messenger_connection_id IS NULL AND NOT (a.data ? 'native_chat_work_link')
              AND (w.forced_route='EXEC' OR (w.forced_route IS NULL AND w.forced_effort='standard')))
             OR (($5 OR ($6 AND w.goal_id IS NOT NULL)) AND a.attempt_number=2 AND NOT(a.data ? 'native_exec_forced')
                 AND ((a.data ? 'native_chat_work_link' AND w.message_platform='internal')
                   OR (NOT (a.data ? 'native_chat_work_link') AND w.message_platform IS NULL
                       AND w.messenger_message_id IS NULL AND w.messenger_connection_id IS NULL
                       AND w.dispatch_result#>'{decision_inference,inference_id}' IS NOT NULL))))
           AND (($6 AND w.goal_id IS NULL AND w.data->'native_process_activity'='true' AND w.data#>'{input_request,key}'=to_jsonb($4::uuid)
             AND w.data#>>'{input_request,status}'='pending' AND a.data#>>'{native_tools,effects,-1,tool_name}'='process_activity_question'
             AND a.data#>>'{native_tools,effects,-1,rejected}'='false' AND NOT(a.data ? 'native_wait'))
             OR ($6 AND w.goal_id IS NOT NULL AND a.data#>>'{native_tools,effects,-1,tool_name}'='goal_ask_referrer'
               AND w.data#>'{input_request,key}'=to_jsonb($4::uuid) AND w.data#>>'{input_request,status}'='pending'
               AND a.data#>>'{native_tools,effects,-1,rejected}'='false' AND NOT(a.data ? 'native_wait')
               AND EXISTS(SELECT FROM public.messenger_interactions i WHERE i.id=$4 AND i.status='PENDING'
                    AND i.kind='goal_referrer_question' AND i.metadata->'work_id'=to_jsonb(w.id)
                    AND i.metadata->'await_work_id'=w.data#>'{input_request,await_work_id}'))
             OR (NOT $5 AND NOT $6 AND a.data#>'{native_wait,request_id}'=to_jsonb($4::uuid))
             OR ($5 AND a.data ? 'native_tools' AND NOT(a.data ? 'native_wait') AND EXISTS (
               SELECT FROM public.work c JOIN public.work_attempts ca ON ca.work_id=c.id AND ca.attempt_number=1
               WHERE c.id=$4 AND c.parent_id=w.id AND c.source_work_id=w.id AND c.requester_agent_id=w.agent_id
                 AND c.data#>'{delegation,attempt}'=to_jsonb(a.id)
                 AND a.data#>>'{native_tools,effects,-1,tool_name}'=CASE WHEN c.data->'delegation' ? 'dialogue_receiver'
                      THEN 'messenger_send_message_to_user' ELSE 'work_run' END
                 AND c.data#>'{delegation,operation}'=a.data#>'{native_tools,effects,-1,operation_id}'
                 AND ca.data->'native_delegation'=c.data->'delegation')))
         FOR NO KEY UPDATE OF w,a",
    ).bind(claim.work_id).bind(claim.attempt_id).bind(crate::app::orchestration::work::native_text::WORKER)
        .bind(request).bind(child).bind(input).fetch_optional(&mut **tx).await.map_err(|_|InferenceError::Storage)?;
    let Some((user, objective, cost, tool)) = candidate else {
        return Ok(false);
    };
    let receipt = serde_json::json!({"run_id":claim.run_id,"status":"paused"});
    let mut projection = serde_json::json!({"schema_version":"galaris.execution-result/v2","success":false,
        "prompt":objective,"system_prompt":"","result":"","messages":[],"disposition":"waiting_for_authorization",
        "authorization_requests":[request],"tools_used":[],"cost":cost,"metadata":{"runtime_run_id":claim.run_id},
        "execution_time":0.0,"failure":null});
    let mut metadata = serde_json::json!({});
    if input{
        if !active.process_activity && tool.as_deref()!=Some("goal_ask_referrer"){return Err(InferenceError::Forbidden)}
        // Input is a suspension of the Work, not another ExecutionResult disposition.
        projection["disposition"]=serde_json::json!("completed");
        projection["success"]=serde_json::json!(true);
        projection["metadata"]["waiting_for_input"]=serde_json::json!(true);
        projection["authorization_requests"]=serde_json::json!([]);
        projection["tools_used"]=serde_json::json!([tool.as_deref().ok_or(InferenceError::Forbidden)?]);
        metadata=serde_json::json!({"native_input":request,"native_input_result":projection});
    }
    if child {
        projection["disposition"] = serde_json::json!("waiting_for_children");
        projection["authorization_requests"] = serde_json::json!([]);
        projection["tools_used"] = serde_json::json!([tool.ok_or(InferenceError::Forbidden)?]);
        metadata = serde_json::json!({"native_children":[request],"native_parent_objective":objective,
            "native_child_result":projection});
    }
    let changed=sqlx::query("UPDATE public.work_attempts SET status=$5,error=NULL,cost=$2,
        finished_at=clock_timestamp(),retryable=false,
        data=data||$6::jsonb||jsonb_build_object('agent_inference_receipts',jsonb_build_object($3::text,$4::jsonb))
        WHERE id=$1 AND status='CLAIMED' AND finished_at IS NULL")
        .bind(claim.attempt_id).bind(cost).bind(inference.to_string()).bind(receipt).bind(if child {"WAITING_CHILDREN"}else if input{"SUCCESS"}else{"WAITING_APPROVAL"}).bind(metadata)
        .execute(&mut **tx).await.map_err(|_|InferenceError::Storage)?;
    if changed.rows_affected() != 1 {
        return Err(InferenceError::Forbidden);
    }
    let mut data = serde_json::json!({"authorization_requests":[request],"pause_reasons":["approval"],
        "native_retry":{"previous_attempt":claim.attempt_id,"requested_by":user}});
    if input{data=serde_json::json!({"pause_reasons":["input"]});}
    if child {
        data.as_object_mut()
            .unwrap()
            .remove("authorization_requests");
        data["pause_reasons"] = serde_json::json!(["child"]);
    }
    let changed=sqlx::query("UPDATE public.work SET status='DISPATCH',paused=true,lease_token=NULL,
        lease_expires_at=NULL,next_attempt_at=NULL,cost=cost+$3,execution_result=$4,
        data=(data-'_agent_run_identity')||$5::jsonb,revision=revision+1,updated_at=clock_timestamp()
        WHERE id=$1 AND lease_token=$2 AND lease_expires_at>clock_timestamp() AND status='EXEC'
            AND NOT paused AND NOT cancel_requested AND deleted_at IS NULL")
        .bind(claim.work_id).bind(proof.lease_token).bind(cost).bind(projection).bind(data)
        .execute(&mut **tx).await.map_err(|_|InferenceError::Storage)?;
    if changed.rows_affected() != 1 {
        return Err(InferenceError::Forbidden);
    }
    let mut notices = vec![("task.update", None, serde_json::json!({"id":claim.work_id}))];
    if input && !active.process_activity {
        // The prompt may already be visible. Delivery is only authorized
        // once the parent has committed its input suspension.
        notices.push(("goal.referrer", None, Value::Null));
    }
    crate::core::websocket::notify_batch(tx, notices)
        .await
        .map_err(|_| InferenceError::Storage)?;
    Ok(true)
}
