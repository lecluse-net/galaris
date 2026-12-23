//! A delegated turn receives an objective, never the parent's credentials or grants.
use super::*;
use crate::app::{
    connection::runtime::WORK_DELEGATION_SCOPE, services::native_capabilities as caps,
};
use sha2::{Digest, Sha256};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    agent_id: i32,
    objective: String,
    label: String,
    mode: Option<String>,
    effort: Option<String>,
    disposition: Option<String>,
    document_access: Option<String>,
    target_work_id: Option<String>,
    expected_revision: Option<i32>,
    reason: Option<String>,
    project_task_uri: Option<String>,
}

fn message_request(args: Value) -> Result<Value, LaunchError> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Message {
        user: String,
        message: String,
        service_code: Option<String>,
        channel: Option<String>,
        wait_for_reply: bool,
    }
    let m: Message = serde_json::from_value(args).map_err(|_| LaunchError::InvalidInput)?;
    let target = m
        .user
        .strip_prefix("agent:")
        .filter(|s| s.len() <= 10 && s.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|s| s.parse::<i32>().ok())
        .filter(|id| *id > 0)
        .ok_or(LaunchError::InvalidInput)?;
    if !m.wait_for_reply
        || m.service_code.as_deref().is_some_and(|s| s != "chat")
        || m.channel.as_deref().is_some_and(|s| s != "internal")
        || m.message.trim().is_empty()
        || m.message.chars().count() > 100_000
    {
        return Err(LaunchError::InvalidInput);
    }
    let text = m
        .message
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('\n', "<br>");
    Ok(json!({"agent_id":target,"label":m.user,"objective":format!("<p>{text}</p>")}))
}

/// A delegation can only begin from the admitted attempt, before it takes
/// another effect. The nullable connection belongs to that same snapshot.
pub(crate) async fn lock_source(
    tx: &mut Tx<'_>,
    claim: &WorkClaim,
    lease: Uuid,
    catalogue: bool,
) -> Result<Option<Option<i32>>, InferenceError> {
    sqlx::query_scalar(
        "SELECT w.messenger_connection_id FROM public.work_attempts a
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
        -- A recorded milestone can change direct to tracked during a fixed
        -- Claude catalogue. Invocation always passes false and stays direct-only.
        AND (w.data->>'organization'='direct' OR ($5 AND w.data->>'organization'='tracked'
            AND a.data#>'{native_tools,effects}' @> '[{\"tool_name\":\"work_update\",\"rejected\":false}]'::jsonb))
        AND NOT w.ai AND NOT w.auto_approve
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
    .map_err(|_| InferenceError::Storage)
}

pub(crate) async fn account(
    tx: &mut Tx<'_>,
    agent: i32,
) -> Result<(i32, i32, String), InferenceError> {
    let (service, connection) = caps::work_tool_access(tx, agent, &caps::WORK_RUN).await?;
    let scope = crate::app::connection::lock_param(tx, connection, WORK_DELEGATION_SCOPE)
        .await
        .map_err(|_| InferenceError::Storage)?
        .unwrap_or_else(|| "team".into());
    matches!(scope.as_str(), "all" | "team")
        .then_some((service, connection, scope))
        .ok_or(InferenceError::Forbidden)
}

async fn peer(
    tx: &mut Tx<'_>,
    agent: i32,
    target: i32,
    user: i32,
    dialogue: bool,
) -> Result<(i32, i32, Option<i32>), InferenceError> {
    let ((_, connection, scope), recipient) = if dialogue {
        let sender = caps::dialogue_account(tx, agent, true).await?;
        let (_, receiver, _) = caps::dialogue_account(tx, target, false).await?;
        (sender, Some(receiver))
    } else {
        (account(tx, agent).await?, None)
    };
    let owner = crate::app::agent::lock_delegation_peer(tx, agent, target, user, scope == "team")
        .await
        .map_err(|_| InferenceError::Storage)?
        .ok_or(InferenceError::Forbidden)?;
    Ok((connection, owner, recipient))
}

/// The Chat composer only submits to its own agent. Its Work executor
/// may subsequently delegate with the same authority as a personal Work,
/// after a direct model decision and with a confirmed private audience.
pub(crate) async fn chat_source(
    tx: &mut Tx<'_>,
    work: Uuid,
    attempt: Uuid,
    user: i32,
) -> Result<bool, InferenceError> {
    let active=sqlx::query_scalar::<_,bool>(
        "SELECT true FROM public.work w
          JOIN public.work_attempts a ON a.work_id=w.id AND a.attempt_number=w.attempt_count
          JOIN public.agents g ON g.id=w.agent_id AND g.user_id=w.requester_user_id AND g.deleted_at IS NULL
          WHERE w.id=$1 AND a.id=$2 AND w.requester_user_id=$3 AND w.message_platform='internal'
            AND a.attempt_number=2 AND a.phase='DISPATCH' AND a.status='CLAIMED'
            AND a.data ? 'native_chat_work_link' AND NOT (a.data ?| ARRAY['native_exec_forced','native_retry_of'])
            AND w.parent_id IS NULL AND w.source_work_id IS NULL AND w.goal_id IS NULL
            AND w.project_task_id IS NULL AND w.plan IS NULL AND w.execution_result IS NULL
            AND w.dispatch_result @> '{\"success\":true,\"driver_code\":\"internal\",\"decision\":{\"route\":\"EXEC\",\"organization\":\"direct\"}}'
          FOR SHARE OF w,a,g"
    ).bind(work).bind(attempt).bind(user).fetch_optional(&mut **tx).await.map_err(|_|InferenceError::Storage)?;
    Ok(active == Some(true)
        && crate::app::work::inference::valid_chat_work_source_in(tx, work, attempt)
            .await
            .map_err(|_| InferenceError::Storage)?)
}

/// Bind both ends of the edge to the admitting attempt. A later retry of
/// either Work cannot silently adopt this operation.
pub(in crate::app::work) async fn validate(
    tx: &mut Tx<'_>,
    child: Uuid,
    parent: Uuid,
    proof: &Value,
) -> Result<(), InferenceError> {
    let (caller,target,user)=sqlx::query_as::<_,(i32,i32,i32)>("SELECT p.agent_id,c.agent_id,p.requester_user_id
        FROM public.work p JOIN public.work c ON c.parent_id=p.id
        JOIN public.work_attempts t ON t.work_id=p.id AND t.id::text=$3::jsonb->>'attempt'
        JOIN public.work_attempts a ON a.work_id=c.id AND a.lease_token=c.lease_token
        WHERE c.id=$1 AND p.id=$2 AND c.source_work_id=p.id AND c.requester_agent_id=p.agent_id
          AND c.requester_user_id=p.requester_user_id AND c.ai AND NOT c.auto_approve AND c.plan IS NULL
          AND c.data->'delegated'='true' AND NOT (c.data ?| ARRAY['plan_step','execution_scope'])
          AND a.data->'native_delegation'=$3 AND NOT (a.data ? 'native_plan_parent')
          AND a.data#>'{agent_run,native_text_only}'='true' AND a.attempt_number=1
          AND c.data->'delegation'=$3 AND c.agent_id::text=$3->>'target' AND p.agent_id::text=$3->>'caller'
          AND c.id::text=$3->>'child' AND c.objective=$3->>'objective'
          AND p.id::text=$3->>'parent' AND p.deleted_at IS NULL AND NOT p.cancel_requested
          AND t.attempt_number=p.attempt_count AND (t.data ? 'native_external' OR
             (t.data ? 'native_text' AND (t.data->'native_exec_forced'='true' OR t.data ? 'native_chat_work_link'
                 OR (p.dispatch_result#>'{decision_inference,inference_id}' IS NOT NULL
                   AND t.data#>'{agent_run,execution_inference_id}'=t.data#>'{native_text,inference_id}'))
              AND t.status IN ('CLAIMED','WAITING_CHILDREN')))
          AND ((p.status='EXEC' AND NOT p.paused AND p.lease_token=t.lease_token
                AND p.lease_expires_at>clock_timestamp() AND t.status='CLAIMED')
            OR (p.status='DISPATCH' AND p.paused AND p.data->'pause_reasons' ? 'child'
                AND t.status='WAITING_CHILDREN' AND t.data->'native_children' ? c.id::text))
        FOR SHARE OF p,c,t,a").bind(child).bind(parent).bind(proof).fetch_optional(&mut **tx).await.map_err(|_|InferenceError::Storage)?.ok_or(InferenceError::Forbidden)?;
    let (connection, owner, recipient) = peer(
        tx,
        caller,
        target,
        user,
        proof.get("dialogue_receiver").is_some(),
    )
    .await?;
    if proof["connection"] != connection
        || proof["owner"] != owner
        || proof["dialogue_receiver"] != json!(recipient)
    {
        return Err(InferenceError::Forbidden);
    }
    Ok(())
}

pub(crate) async fn run(
    tx: &mut Tx<'_>,
    store: &InferenceStore,
    key: &Encryption,
    agent: i32,
    (parent, user): (Uuid, i32),
    args: Value,
    operation: Option<Uuid>,
    internal_attempt: Option<(Uuid, bool)>,
) -> Result<Uuid, LaunchError> {
    let digest = hex::encode(Sha256::digest(args.to_string().as_bytes()));
    let dialogue = internal_attempt.is_some_and(|(_, message)| message);
    let internal_attempt = internal_attempt.map(|(attempt, _)| attempt);
    let args = if dialogue {
        message_request(args)?
    } else {
        args
    };
    let request: Request = serde_json::from_value(args).map_err(|_| LaunchError::InvalidInput)?;
    let target = request.agent_id;
    let label = request.label.trim();
    if label.is_empty()
        || label.chars().count() > 200
        || label.contains('\0')
        || request
            .disposition
            .as_deref()
            .is_some_and(|s| s != "CREATE_NEW")
        || request
            .document_access
            .as_deref()
            .is_some_and(|s| !matches!(s, "read" | "write"))
        || request.target_work_id.is_some()
        || request.expected_revision.is_some()
        || request.reason.is_some()
        || request.project_task_uri.is_some()
        || !matches!(
            request.mode.as_deref(),
            None | Some("auto" | "exec" | "EXEC")
        )
    {
        return Err(LaunchError::InvalidInput);
    }
    let effort = match request.effort.as_deref() {
        None | Some("standard" | "auto") => Effort::Standard,
        Some("high") => Effort::High,
        _ => return Err(LaunchError::InvalidInput),
    };
    let html = super::super::native_create::generated_objective(&request.objective)
        .ok_or(LaunchError::InvalidInput)?;
    let text = plain_objective(&html, "text/html").ok_or(LaunchError::InvalidInput)?;
    if text.to_ascii_lowercase().contains("://") {
        return Err(LaunchError::Unsupported);
    }
    let (connection, owner, recipient) = peer(tx, agent, target, user, dialogue).await?;
    let (attempt,rounds,language):(Uuid,i32,String)=sqlx::query_as("SELECT t.id,COALESCE((w.data->>'collab_rounds')::int,0),
        lower(coalesce(nullif(btrim(w.data->>'language'),''),u.language,'en'))
        FROM public.work w JOIN public.users u ON u.id=w.requester_user_id AND u.is_active
        JOIN public.work_attempts t ON t.work_id=w.id AND w.lease_token=t.lease_token
        WHERE w.id=$1 AND w.agent_id=$2 AND w.requester_user_id=$3 AND w.lease_owner=$4
          AND w.parent_id IS NULL AND w.deleted_at IS NULL AND NOT w.cancel_requested AND NOT w.paused
          AND w.status='EXEC' AND t.status='CLAIMED' AND w.lease_expires_at>clock_timestamp()
          AND (($5::uuid IS NULL AND t.data ?& ARRAY['native_external','external_sent','native_runtime_grant'])
            OR (t.id=$5 AND (t.data->'native_exec_forced'='true' OR t.data ? 'native_chat_work_link'
                OR (w.dispatch_result#>'{decision_inference,inference_id}' IS NOT NULL
                  AND t.data#>'{agent_run,execution_inference_id}'=t.data#>'{native_text,inference_id}')) AND t.data ? 'native_text'
                AND NOT(t.data ? 'native_external') AND t.attempt_number=2))
         FOR SHARE OF w,t")
        .bind(parent).bind(agent).bind(user).bind(WORKER).bind(internal_attempt).fetch_optional(&mut **tx).await?.ok_or(LaunchError::Forbidden)?;
    let limit = crate::core::params::lock_stored_value(tx, "WORK_ASK_AGENT_MAX_ROUNDS")
        .await?
        .map(|s| s.trim().parse::<i32>().unwrap_or(0))
        .unwrap_or(5);
    if !(1..=50).contains(&limit) || !(0..limit).contains(&rounds) {
        return Err(LaunchError::Forbidden);
    }
    let op = operation
        .map(|id| id.to_string())
        .unwrap_or_else(|| format!("{attempt}:{digest}"));
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,0))")
        .bind(format!("delegation:{parent}:{op}"))
        .execute(&mut **tx)
        .await?;
    if let Some((id, saved)) = sqlx::query_as::<_, (Uuid, Value)>(
        "SELECT id,data->'delegation' FROM public.work
        WHERE parent_id=$1 AND data#>>'{delegation,operation}'=$2 FOR SHARE",
    )
    .bind(parent)
    .bind(&op)
    .fetch_optional(&mut **tx)
    .await?
    {
        if saved["digest"] != digest
            || saved["attempt"] != json!(attempt)
            || saved["owner"] != owner
            || saved["connection"] != connection
            || saved["dialogue_receiver"] != json!(recipient)
        {
            return Err(LaunchError::Conflict);
        }
        return Ok(id);
    }
    let model = catalog::resolve_target(tx, target, user, effort, None, Some(key), WorkDriver::ClaudeEmbedded).await?;
    let id = Uuid::new_v4();
    check_capacity(tx, id, target, owner, model.parallel_work_items).await?;
    let mut proof = json!({"operation":op,"digest":digest,"parent":parent,"child":id,"caller":agent,"target":target,
        "attempt":attempt,"connection":connection,"owner":owner,"objective":html});
    if let Some(receiver) = recipient {
        proof["dialogue_receiver"] = json!(receiver);
    }
    sqlx::query("INSERT INTO public.work
        (id,label,objective,objective_media_type,status,ai,auto_approve,cost,effort,agent_id,requester_user_id,
         requester_agent_id,parent_id,source_work_id,data,created_by,updated_by)
        VALUES($1,$2,$3,'text/html','DISPATCH',true,false,0,$4,$5,$6,$7,$8,$8,$9,$6,$6)")
        .bind(id).bind(label).bind(&html).bind(if effort==Effort::High{"high"}else{"standard"})
        .bind(target).bind(user).bind(agent).bind(parent).bind(json!({"delegated":true,"delegation":proof,"language":language}))
        .execute(&mut **tx).await?;
    let (run, request) = text_turn(&model, id, target, 0., text, &language);
    let lease = Uuid::new_v4();
    persist_execution(tx, &run, lease, user, ExecutionStart::Delegated(proof)).await?;
    execution::reserve_operation(store, tx, run.inference_id, &request, &run.claim, lease).await?;
    crate::core::websocket::notify(tx, "task.update", None, json!({"id":id})).await?;
    Ok(id)
}

/// A child may have completed already. Authorize the stable delegation edge
/// against this parent's active attempt and the current peer account.
pub(in crate::app::work) async fn authorize_read(
    tx: &mut Tx<'_>,
    agent: i32,
    user: i32,
    parent: Uuid,
    child: Uuid,
) -> Result<(), InferenceError> {
    let (target,proof):(i32,Value)=sqlx::query_as(
        "SELECT c.agent_id,c.data->'delegation' FROM public.work p
         JOIN public.work c ON c.parent_id=p.id AND c.source_work_id=p.id
         JOIN public.work_attempts t ON t.work_id=p.id AND t.attempt_number=p.attempt_count
            AND t.lease_token=p.lease_token AND t.status='CLAIMED' AND t.finished_at IS NULL
         JOIN public.work_attempts a ON a.work_id=c.id AND a.attempt_number=1
            AND a.data->'native_delegation'=c.data->'delegation'
         WHERE p.id=$1 AND c.id=$2 AND p.deleted_at IS NULL AND c.deleted_at IS NULL
           AND p.agent_id=$3 AND c.requester_agent_id=$3 AND p.requester_user_id=$4 AND c.requester_user_id=$4
           AND p.status='EXEC' AND NOT p.paused AND NOT p.cancel_requested AND p.lease_expires_at>clock_timestamp()
           AND t.data ?& ARRAY['native_external','external_sent','native_runtime_grant']
           AND c.data->'delegated'='true' AND c.data#>'{delegation,parent}'=to_jsonb(p.id)
           AND c.data#>'{delegation,child}'=to_jsonb(c.id) AND c.data#>'{delegation,attempt}'=to_jsonb(t.id)
           AND c.data#>'{delegation,caller}'=to_jsonb(p.agent_id) AND c.data#>'{delegation,target}'=to_jsonb(c.agent_id)
           AND c.data#>>'{delegation,objective}'=c.objective
         FOR SHARE OF p,c,t,a")
        .bind(parent).bind(child).bind(agent).bind(user).fetch_optional(&mut **tx).await.map_err(|_|InferenceError::Storage)?.ok_or(InferenceError::Forbidden)?;
    let (connection, owner, _) = peer(tx, agent, target, user, false).await?;
    if proof["connection"] != connection || proof["owner"] != owner {
        return Err(InferenceError::Forbidden);
    }
    Ok(())
}

/// Synthesis carries previous contributions across attempts. Recheck their
/// membership and ownership before disclosing the prompt or accepting output.
pub(in crate::app::work) async fn evidence_allowed(
    tx: &mut Tx<'_>,
    parent: Uuid,
    agent: i32,
    user: i32,
    ids: &[Uuid],
) -> Result<bool, sqlx::Error> {
    if ids.is_empty() {
        return Ok(true);
    }
    let rows = sqlx::query_as::<_, (i32, Value)>(
        "SELECT c.agent_id,c.data->'delegation' FROM public.work c
        JOIN public.work_attempts a ON a.work_id=c.id AND a.attempt_number=1
           AND a.data->'native_delegation'=c.data->'delegation'
        WHERE c.parent_id=$1 AND c.source_work_id=$1 AND c.id=ANY($2)
          AND c.requester_agent_id=$3 AND c.requester_user_id=$4 AND c.deleted_at IS NULL
          AND c.data->'fanned_in'='true' AND c.data->'delegated'='true'
          AND c.status IN ('SUCCESS','ERROR') AND c.lease_token IS NULL
          AND c.data#>'{delegation,child}'=to_jsonb(c.id)
          AND c.data#>'{delegation,target}'=to_jsonb(c.agent_id)
          AND c.data#>>'{delegation,objective}'=c.objective
        ORDER BY c.agent_id,c.id FOR SHARE OF c,a",
    )
    .bind(parent)
    .bind(ids)
    .bind(agent)
    .bind(user)
    .fetch_all(&mut **tx)
    .await?;
    if rows.len() != ids.len() {
        return Ok(false);
    }
    let mut previous = None;
    for (target, proof) in rows {
        let dialogue = proof.get("dialogue_receiver").is_some();
        if previous.is_none_or(|(id, _, _, receiver): (i32, i32, i32, Option<i32>)| {
            id != target || receiver.is_some() != dialogue
        }) {
            match peer(tx, agent, target, user, dialogue).await {
                Ok((connection, owner, receiver)) => {
                    previous = Some((target, connection, owner, receiver))
                }
                Err(InferenceError::Storage) => {
                    return Err(sqlx::Error::Protocol(
                        "Cannot verify delegated Work evidence".into(),
                    ));
                }
                Err(_) => return Ok(false),
            }
        }
        if !previous.is_some_and(|(_, connection, owner, receiver)| {
            proof["owner"] == owner
                && proof["connection"] == connection
                && proof["dialogue_receiver"] == json!(receiver)
        }) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Consume only the child created by the previous attempt of this run.
/// A Chat turn also retains its original link, role, model and request budget.
pub(crate) async fn synthesis(
    tx: &mut Tx<'_>,
    work: Uuid,
    attempt: Uuid,
    chat: bool,
) -> Result<bool, sqlx::Error> {
    let Some((child,agent,user))=sqlx::query_as::<_,(Uuid,i32,i32)>(
        "SELECT c.id,w.agent_id,w.requester_user_id FROM public.work w
         JOIN public.work_attempts a ON a.work_id=w.id AND a.attempt_number=w.attempt_count
         JOIN public.work_attempts p ON p.work_id=w.id AND p.attempt_number=a.attempt_number-1
         JOIN public.work_attempts d ON d.work_id=w.id AND d.attempt_number=1
         JOIN public.work c ON c.parent_id=w.id AND c.source_work_id=w.id
         WHERE w.id=$1 AND a.id=$2 AND w.requester_user_id IS NOT NULL
           AND p.status='WAITING_CHILDREN' AND p.finished_at IS NOT NULL AND NOT p.retryable
           AND p.phase='DISPATCH' AND p.worker_id=a.worker_id AND p.data->>'native_parent_objective'=w.objective
           AND p.data#>'{agent_run,request_run_id}'=a.data#>'{agent_run,request_run_id}'
           AND p.data->'native_children'=jsonb_build_array(c.id)
           AND a.data->'native_retry_of'=to_jsonb(p.id)
           AND a.data->'native_synthesis_children'=p.data->'native_children'
           AND c.data#>'{delegation,attempt}'=to_jsonb(p.id)
           AND p.data#>>'{native_tools,effects,-1,tool_name}'=CASE WHEN c.data->'delegation' ? 'dialogue_receiver'
                    THEN 'messenger_send_message_to_user' ELSE 'work_run' END
           AND c.data#>'{delegation,operation}'=p.data#>'{native_tools,effects,-1,operation_id}'
           AND ((NOT $3 AND a.data->'native_exec_forced'='true' AND p.data->'native_exec_forced'='true'
                AND NOT (a.data ? 'native_chat_work_link' OR p.data ? 'native_chat_work_link'))
             OR (a.attempt_number=3 AND NOT (p.data ? 'native_exec_forced' OR a.data ? 'native_exec_forced')
           AND (($3 AND w.message_platform='internal'
                AND p.data->'native_chat_work_link'=a.data->'native_chat_work_link'
                AND p.data->'native_chat_work_role_id'=a.data->'native_chat_work_role_id')
             OR (NOT $3 AND w.message_platform IS NULL AND w.messenger_message_id IS NULL
                AND w.messenger_connection_id IS NULL AND w.message_group_id IS NULL
                AND NOT (a.data ? 'native_chat_work_link' OR p.data ? 'native_chat_work_link')
                AND NOT EXISTS (SELECT FROM public.conversation_work_links l WHERE l.work_id=w.id)))
           AND a.data#>'{agent_run,retry_dispatch}'=d.data#>'{native_text,inference_id}'
           AND p.data#>ARRAY['agent_inference_receipts',p.data#>>'{native_text,inference_id}']
              =jsonb_build_object('run_id',a.data#>'{agent_run,request_run_id}','status','paused')
           AND (w.effort='high' OR ((p.data#>'{native_text,claim}'=d.data#>'{native_text,dispatch,executor_claim}'
                 OR (d.data#>>'{native_text,dispatch,executor_claim,driver}'='internal'
                   AND p.data#>>'{native_text,claim,driver}'='claude_embedded'
                   AND p.data#>'{native_text,claim}'=jsonb_set(d.data#>'{native_text,dispatch,executor_claim}',
                       '{driver}',to_jsonb('claude_embedded'::text))))
                AND p.data#>'{native_text,inference_id}'=d.data#>'{native_text,dispatch,executor_id}'))))
           AND a.data#>>'{native_text,claim,driver}' IN ('internal','claude_embedded')
           AND ((p.data#>>'{native_text,claim,driver}'='internal'
                 AND (p.data#>'{native_text,claim}')-'attempt_id'=(a.data#>'{native_text,claim}')-'attempt_id')
             OR (p.data#>>'{native_text,claim,driver}'='claude_embedded'
                 AND (p.data#>'{native_text,claim}')-ARRAY['attempt_id','driver']
                     =(a.data#>'{native_text,claim}')-ARRAY['attempt_id','driver']
                 AND NOT (a.data ?| ARRAY['native_tools','native_wait','native_mutations','agent_checkpoint'])
                 AND EXISTS (SELECT FROM public.llm_inferences i
                   WHERE i.id=CASE WHEN pg_input_is_valid(p.data#>>'{native_text,inference_id}','uuid')
                               THEN (p.data#>>'{native_text,inference_id}')::uuid END
                     AND to_jsonb(i.id)=p.data#>'{native_text,inference_id}' AND i.status='paused'
                     AND i.authority->'manual_driver'='true'::jsonb
                     AND i.authority#>'{origin_claim,claim}'=p.data#>'{native_text,claim}'
                     AND i.authority#>'{origin_claim,lease_token}'=to_jsonb(p.lease_token))))
         FOR SHARE OF w,a,p,d,c"
    ).bind(work).bind(attempt).bind(chat).fetch_optional(&mut **tx).await? else{return Ok(false)};
    Ok(authorize::lock_any(tx, user, None, &["WORK_EDIT"]).await?
        && evidence_allowed(tx, work, agent, user, &[child]).await?)
}

/// A stopped child cannot leave a parent waiting for input that will never arrive.
/// Suppress the Chat notification when authorization to use its evidence expired.
pub(super) async fn close_failed_contribution(
    tx: &mut Tx<'_>,
    work: Uuid,
) -> Result<(), sqlx::Error> {
    let Some((link,count))=sqlx::query_as::<_,(Option<String>,i32)>(
        "UPDATE public.work w SET
            data=w.data-'collab_context',
            execution_result=CASE WHEN a.status='WAITING_CHILDREN' THEN w.execution_result||jsonb_build_object(
               'disposition','completed','success',false,'result','',
               'failure',jsonb_build_object('code','runtime','message',w.last_error,
                                            'retry','never','effects','possible')) ELSE w.execution_result END
        FROM public.work_attempts a
        WHERE w.id=$1 AND w.status='ERROR' AND w.lease_token IS NULL
          AND a.work_id=w.id AND a.attempt_number=w.attempt_count AND a.worker_id=$2
          AND a.data ? 'native_text' AND ((a.status='WAITING_CHILDREN'
          AND w.execution_result=a.data->'native_child_result'
          AND w.execution_result->>'disposition'='waiting_for_children') OR (a.status='CANCELLED' AND a.data ? 'native_synthesis_children'))
        RETURNING a.data->>'native_chat_work_link',w.attempt_count"
    ).bind(work).bind(WORKER).fetch_optional(&mut **tx).await? else{return Ok(())};
    if let Some(link) = link.and_then(|id| Uuid::parse_str(&id).ok()) {
        skip_delivery(tx, work, link, count).await?;
    }
    Ok(())
}

async fn skip_delivery(
    tx: &mut Tx<'_>,
    work: Uuid,
    link: Uuid,
    count: i32,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE public.conversation_work_links SET notification_state='SKIPPED',
             notification_work_attempt_count=$3,notification_attempt_count=notification_attempt_count+1
             WHERE work_id=$1 AND id=$2 AND notification_state='IDLE'
              AND coalesce(notification_work_attempt_count,0)=0 AND notification_message_id IS NULL
              AND notification_lease_token IS NULL AND notification_lease_expires_at IS NULL")
        .bind(work).bind(link).bind(count).execute(&mut **tx).await?;
    Ok(())
}
