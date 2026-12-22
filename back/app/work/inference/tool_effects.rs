//! Last line of defense for transactional mutations and remote commands. The result belongs
//! to the harness checkpoint. Only identities and the hash of the exact call
//! are retained here, including when a later attempt takes over the same run.

use super::{InferenceError, Postgres, Transaction, Uuid, WorkClaim};
use crate::app::harness::checkpoint::effects::EffectCall;
use sha2::{Digest, Sha256};
pub(crate) mod service_skill;

/// An empty tool history is distinct from a missing or superseded attempt.
pub(crate) async fn locked_tool_proof(
    tx: &mut Transaction<'_, Postgres>,
    claim: &WorkClaim,
    lease: Uuid,
) -> Result<Option<serde_json::Value>, InferenceError> {
    sqlx::query_scalar(
        "SELECT data->'native_tools' FROM public.work_attempts
         WHERE id=$1 AND work_id=$2 AND lease_token=$3 AND status='CLAIMED' AND finished_at IS NULL
           AND NOT data ?| ARRAY['native_wait','native_pending_effect'] FOR SHARE",
    )
    .bind(claim.attempt_id)
    .bind(claim.work_id)
    .bind(lease)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|_| InferenceError::Storage)?
    .ok_or(InferenceError::Forbidden)
}

/// The role is frozen at admission. A malformed snapshot must never
/// silently become an unscoped requester.
pub(crate) async fn requester_role(
    tx: &mut Transaction<'_, Postgres>,
    claim: &WorkClaim,
) -> Result<Option<i32>, InferenceError> {
    let role = sqlx::query_scalar::<_, serde_json::Value>(
        "SELECT coalesce(data->'native_chat_work_role_id',data#>'{native_openai,role}','null'::jsonb)
         FROM public.work_attempts WHERE id=$1 AND work_id=$2 FOR SHARE",
    )
    .bind(claim.attempt_id)
    .bind(claim.work_id)
    .fetch_one(&mut **tx)
    .await
    .map_err(|_| InferenceError::Storage)?;
    serde_json::from_value(role).map_err(|_| InferenceError::Forbidden)
}

/// Called after authorize_work has locked the attempt and its Work.
pub(crate) async fn french(
    tx: &mut Transaction<'_, Postgres>,
    claim: &WorkClaim,
) -> Result<bool, InferenceError> {
    sqlx::query_scalar(
        "SELECT lower(coalesce(nullif(btrim(w.data->>'language'),''),u.language,'en'))='fr'
         FROM public.work w LEFT JOIN public.users u ON u.id=w.requester_user_id
         WHERE w.id=$1",
    )
    .bind(claim.work_id)
    .fetch_one(&mut **tx)
    .await
    .map_err(|_| InferenceError::Storage)
}

fn digest<T: serde::Serialize>(value: T) -> Result<String, InferenceError> {
    let bytes = serde_json::to_vec(&value).map_err(|_| InferenceError::Storage)?;
    Ok(hex::encode(Sha256::digest(bytes)))
}

/// A discovery leaf can only contribute one inventory to its parked plan.
pub(crate) async fn can_create_inventory(
    tx: &mut Transaction<'_, Postgres>,
    root: Uuid,
    leaf: Uuid,
) -> Result<bool, InferenceError> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM public.work w
         JOIN public.work discovery ON discovery.parent_id=w.id
         WHERE w.id=$1 AND w.status='PLAN' AND w.paused AND w.plan ? 'collection'
           AND w.plan->'cursor'='0' AND discovery.id=$2 AND discovery.data->'plan_step'='0'
           AND NOT EXISTS(SELECT FROM jsonb_array_elements(w.data#>'{working_set,resources}') item
             WHERE item->'producer_work_id'=to_jsonb(discovery.id)
               AND item#>>'{metadata,last_operation}'='file_create'))",
    )
    .bind(root)
    .bind(leaf)
    .fetch_one(&mut **tx)
    .await
    .map_err(|_| InferenceError::Storage)
}

pub(crate) async fn reserve(
    tx: &mut Transaction<'_, Postgres>,
    claim: &WorkClaim,
    lease: Uuid,
    call: &EffectCall,
    account: &impl serde::Serialize,
) -> Result<(), InferenceError> {
    // serialize on the attempt *before* checking older receipts. Fail closed
    // instead of waiting to upgrade two concurrent shared authority locks.
    sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM public.work_attempts WHERE id=$1 AND work_id=$2
           AND status='CLAIMED' AND lease_token=$3 FOR UPDATE SKIP LOCKED",
    )
    .bind(claim.attempt_id)
    .bind(claim.work_id)
    .bind(lease)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|_| InferenceError::Storage)?
    .ok_or(InferenceError::Forbidden)?;
    let op = digest((claim.run_id, call.operation_id))?;
    let provider = digest((claim.run_id, call.turn_id, &call.tool_call_id))?;
    let proof = digest((account, call))?;
    // Keep the sealed wait until settlement, but report that the human
    // has answered as soon as the approved effect starts (even for slow I/O).
    let resumed = sqlx::query_scalar::<_, bool>(
        "UPDATE public.work_attempts SET data=jsonb_set(data,'{native_mutations}',
             COALESCE(data->'native_mutations','{}'::jsonb) ||
             jsonb_build_object($3::text,$5::text,$4::text,$5::text))
             || CASE WHEN data ? 'native_wait' THEN jsonb_build_object('runtime_activity',
                    jsonb_build_object('run_id',$6::uuid,'at',clock_timestamp(),'approval',false))
                ELSE '{}'::jsonb END
         WHERE id=$1 AND work_id=$2 AND jsonb_typeof(data)='object'
           AND NOT EXISTS (
             SELECT FROM public.work_attempts other
              WHERE other.work_id=$2 AND other.data ? 'native_mutations'
                AND (jsonb_typeof(other.data->'native_mutations') <> 'object'
                     OR (other.data->'native_mutations') ?| ARRAY[$3::text,$4::text]))
         RETURNING data ? 'native_wait'",
    )
    .bind(claim.attempt_id)
    .bind(claim.work_id)
    .bind(op)
    .bind(provider)
    .bind(proof)
    .bind(claim.run_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|_| InferenceError::Storage)?
    .ok_or(InferenceError::Forbidden)?;
    if resumed {
        crate::app::work::control::publish(tx, claim.work_id)
            .await
            .map_err(|_| InferenceError::Storage)?;
    }
    Ok(())
}

/// Commit this marker before SSH I/O. If the lease expires after dispatch,
/// a checkpoint from a previous turn cannot safely resume the operation.
pub(crate) async fn reserve_external(
    tx: &mut Transaction<'_, Postgres>,
    claim: &WorkClaim,
    lease: Uuid,
    call: &EffectCall,
    account: &impl serde::Serialize,
) -> Result<(), InferenceError> {
    reserve(tx, claim, lease, call, account).await?;
    let rows = sqlx::query(
        "UPDATE public.work_attempts SET data=jsonb_set(data,'{native_pending_effect}',to_jsonb($2::uuid))
         WHERE id=$1 AND NOT data ?| ARRAY['native_pending_effect','native_wait','native_pause_by']
           AND data#>>'{call_recovery,state}' IS DISTINCT FROM 'requested'",
    )
    .bind(claim.attempt_id)
    .bind(call.operation_id)
    .execute(&mut **tx)
    .await
    .map_err(|_| InferenceError::Storage)?;
    (rows.rows_affected() == 1)
        .then_some(())
        .ok_or(InferenceError::Forbidden)
}

/// Clear the marker only together with the sealed receipt and checkpoint.
pub(crate) async fn finish_external(
    tx: &mut Transaction<'_, Postgres>,
    claim: &WorkClaim,
    call: &EffectCall,
    account: &impl serde::Serialize,
    result: &serde_json::Value,
) -> Result<(), InferenceError> {
    finish(tx, claim, call, account, result).await?;
    let rows = sqlx::query(
        "UPDATE public.work_attempts SET data=data-'native_pending_effect'
         WHERE id=$1 AND data->'native_pending_effect'=to_jsonb($2::uuid)",
    )
    .bind(claim.attempt_id)
    .bind(call.operation_id)
    .execute(&mut **tx)
    .await
    .map_err(|_| InferenceError::Storage)?;
    (rows.rows_affected() == 1)
        .then_some(())
        .ok_or(InferenceError::Forbidden)
}

/// Seal a local result before the enclosing checkpoint can commit. A proof
/// of reservation alone never authorizes a result, including a refusal.
pub(crate) async fn finish(
    tx: &mut Transaction<'_, Postgres>,
    claim: &WorkClaim,
    call: &EffectCall,
    account: &impl serde::Serialize,
    result: &serde_json::Value,
) -> Result<(), InferenceError> {
    let rows = sqlx::query(
        "UPDATE public.work_attempts SET data=jsonb_set(data,ARRAY['native_mutations',$2::text],to_jsonb($4::text))
         WHERE id=$1 AND data->'native_mutations'->>$2::text=$3",
    )
    .bind(claim.attempt_id)
    .bind(digest((claim.run_id, call.operation_id))?)
    .bind(digest((account, call))?)
    .bind(digest((account, call, result))?)
    .execute(&mut **tx)
    .await
    .map_err(|_| InferenceError::Storage)?;
    (rows.rows_affected() == 1)
        .then_some(())
        .ok_or(InferenceError::Forbidden)
}

pub(crate) async fn verify(
    tx: &mut Transaction<'_, Postgres>,
    claim: &WorkClaim,
    call: &EffectCall,
    account: &impl serde::Serialize,
    result: &serde_json::Value,
) -> Result<(), InferenceError> {
    let found = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT FROM public.work_attempts WHERE work_id=$1
           AND data->'native_mutations'->>$2::text=$3 AND data->'native_mutations'->>$4::text=$5)",
    )
    .bind(claim.work_id)
    .bind(digest((claim.run_id, call.operation_id))?)
    .bind(digest((account, call, result))?)
    .bind(digest((claim.run_id, call.turn_id, &call.tool_call_id))?)
    .bind(digest((account, call))?)
    .fetch_one(&mut **tx)
    .await
    .map_err(|_| InferenceError::Storage)?;
    found.then_some(()).ok_or(InferenceError::Forbidden)
}

/// Resolve the exact owner under the Work stop transaction, including soft
/// deletion. Pending approvals must not survive the source of their authority.
/// Keep the stop compatible with key-share locks from in-flight LLM traces.
pub(crate) async fn lock_work_agent(
    tx: &mut Transaction<'_, Postgres>,
    work_id: Uuid,
) -> Result<Option<i32>, InferenceError> {
    sqlx::query_scalar("SELECT agent_id FROM public.work WHERE id=$1 FOR NO KEY UPDATE")
        .bind(work_id)
        .fetch_one(&mut **tx)
        .await
        .map_err(|_| InferenceError::Storage)
}

/// A credential minted by the legacy runtime cannot be transferred to a
/// native Work attempt, even if an old grant row survived a worker restart.
pub(crate) async fn runtime_snapshot(
    db: &mut Transaction<'_, Postgres>,
    agent: i32,
    work: Uuid,
    attempt: Uuid,
) -> Result<Option<serde_json::Value>, sqlx::Error> {
    sqlx::query_scalar("SELECT jsonb_build_object('work_id',w.id,'objective',w.objective,'effort',w.effort)
        FROM public.work w JOIN public.work_attempts a ON a.work_id=w.id AND a.lease_token=w.lease_token
        WHERE w.id=$1 AND w.agent_id=$2 AND a.id=$3 AND w.deleted_at IS NULL
          AND NOT w.cancel_requested AND NOT w.paused AND w.status='EXEC'
          AND w.lease_expires_at>clock_timestamp() AND a.status='CLAIMED' AND a.finished_at IS NULL
          AND w.lease_owner IS DISTINCT FROM 'rust-task-text' AND a.worker_id IS DISTINCT FROM 'rust-task-text'
        FOR SHARE OF w,a")
        .bind(work).bind(agent).bind(attempt).fetch_optional(&mut **db).await
}

/// Publish the private artifact in the same commit as the creation and receipt.
pub(crate) async fn record_file(
    tx: &mut Transaction<'_, Postgres>,
    work: Uuid,
    operation: Uuid,
    uri: &str,
    title: &str,
    name: &str,
    revision: i32,
) -> Result<(), InferenceError> {
    use serde_json::{Value, json};
    let (root,mut ledger)=sqlx::query_as::<_,(Uuid,Value)>("WITH RECURSIVE tree(id,parent_id) AS (
 SELECT id,parent_id FROM public.work WHERE id=$1 UNION SELECT w.id,w.parent_id FROM public.work w JOIN tree t ON w.id=t.parent_id)
 SELECT w.id,coalesce(w.data->'working_set','{}'::jsonb) FROM public.work w JOIN tree t ON w.id=t.id WHERE t.parent_id IS NULL FOR NO KEY UPDATE OF w SKIP LOCKED")
 .bind(work).fetch_optional(&mut **tx).await.map_err(|_|InferenceError::Storage)?.ok_or(InferenceError::Forbidden)?;
    let object = ledger.as_object_mut().ok_or(InferenceError::Storage)?;
    let schema = "galaris.working-set/v1";
    if object
        .entry("schema_version")
        .or_insert(json!(schema))
        .as_str()
        != Some(schema)
    {
        return Err(InferenceError::Storage);
    }
    let version = object
        .entry("version")
        .or_insert(json!(0))
        .as_u64()
        .and_then(|v| v.checked_add(1))
        .ok_or(InferenceError::Storage)?;
    let resources = object
        .entry("resources")
        .or_insert(json!([]))
        .as_array_mut()
        .ok_or(InferenceError::Storage)?;
    if let Some(entry) = resources.iter_mut().find(|entry| entry["reference"] == uri) {
        if name == "file_create" {
            return Ok(());
        }
        if entry["producer_work_id"] != json!(work)
            || entry["metadata"]["produced"] != true
            || !crate::app::work::file_links::active(entry)
        {
            return Err(InferenceError::Forbidden);
        }
        entry["label"] = json!(title);
        entry["revision"] = json!(revision);
        entry["metadata"]["last_operation"] = json!(name);
        entry["metadata"]["operation_id"] = json!(operation);
        entry["updated_at"] = json!(chrono::Utc::now());
    } else {
        resources.push(json!({"resource_type":"artifact","role":format!("file:{uri}"),"reference":uri,"label":title,"revision":revision,"state":"active","producer_work_id":work,"metadata":{"runtime":"internal","last_operation":name,"operation_id":operation,"produced":true},"updated_at":chrono::Utc::now()}));
    }
    while resources.len() > 100 {
        let index = resources
            .iter()
            .position(|v| v["state"].as_str().is_some_and(|s| s != "active"))
            .unwrap_or(0);
        resources.remove(index);
    }
    ledger["version"] = json!(version);
    sqlx::query("UPDATE public.work SET data=jsonb_set(coalesce(data,'{}'::jsonb),'{working_set}',$2) WHERE id=$1").bind(root).bind(ledger).execute(&mut **tx).await.map_err(|_|InferenceError::Storage)?;
    Ok(())
}

pub(crate) async fn create_file(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    work: Uuid,
    operation: Uuid,
    args: serde_json::Value,
) -> Result<String, InferenceError> {
    let (value, title) =
        crate::app::document::work_files::data::create(tx, agent, work, operation, args).await?;
    let uri = value["uri"].as_str().ok_or(InferenceError::Storage)?;
    record_file(tx, work, operation, uri, &title, "file_create", 1).await?;
    Ok(value.to_string())
}

/// A delegated, scheduled or cross-channel Work cannot select a manager's
/// private Chat through a fallback. Historical Work pins also live in data.
pub(crate) async fn room_reader(
    tx: &mut Transaction<'_, Postgres>,
    claim: &WorkClaim,
    user: i32,
    connection: i32,
) -> Result<(), InferenceError> {
    room_access(tx, claim.work_id, claim.agent_id, user, connection, false).await.map(|_| ())
}

/// Only the summary tool can carry a private contact into a room read.
/// Its transcript and the address book identity are checked again on replay.
pub(crate) async fn room_access(
    tx: &mut Transaction<'_, Postgres>,
    work: Uuid,
    agent: i32,
    user: i32,
    connection: i32,
    summary: bool,
) -> Result<Option<Uuid>, InferenceError> {
    let found=sqlx::query_scalar::<_,Option<Uuid>>("SELECT w.contact_memory_item_id FROM public.work w
        JOIN public.agents a ON a.id=w.agent_id AND a.user_id=w.requester_user_id
        WHERE w.id=$1 AND w.agent_id=$2 AND w.requester_user_id=$3 AND w.requester_agent_id IS NULL
          AND w.parent_id IS NULL AND w.source_work_id IS NULL AND w.goal_id IS NULL
          AND w.project_task_id IS NULL AND w.plan IS NULL AND w.deleted_at IS NULL
          AND (w.contact_memory_item_id IS NULL OR $5)
          AND ((w.topic_id IS NULL AND (w.contact_memory_item_id IS NULL OR
              (w.message_group_id IS NULL AND w.messenger_message_id IS NULL AND w.message_platform IS NULL))) OR EXISTS(
              SELECT FROM public.conversation_work_links l
              JOIN public.conversation_rounds r ON r.id=l.round_id
              JOIN public.messenger_rooms room ON room.id=r.room_id
              WHERE l.work_id=w.id AND r.topic_id IS NOT DISTINCT FROM w.topic_id AND r.requester_user_id=$3
                AND r.contact_memory_item_id IS NOT DISTINCT FROM w.contact_memory_item_id
                AND w.messenger_connection_id=$4 AND room.connection_id=$4
                AND w.message_group_id=room.id::text AND w.message_platform='internal'
                AND room.deleted_at IS NULL AND w.data->'conversation_round_id'=to_jsonb(r.id)
              FOR SHARE OF l,r,room))
          AND (w.messenger_connection_id IS NULL OR w.messenger_connection_id=$4)
          AND coalesce(w.data->>'messenger_connection_id',$4::integer::text)=$4::integer::text
          AND coalesce(w.data->>'connection_id',$4::integer::text)=$4::integer::text
          AND coalesce(w.message_platform,w.data->>'message_platform',w.data->>'goal_referrer_platform','internal') IN ('internal','chat')
          AND (w.messenger_message_id IS NULL OR w.messenger_connection_id=$4)
          FOR SHARE OF w,a")
        .bind(work).bind(agent).bind(user).bind(connection).bind(summary)
        .fetch_optional(&mut **tx).await.map_err(|_|InferenceError::Storage)?
        .ok_or(InferenceError::Forbidden)?;
    if let Some(contact) = found
        && !crate::app::contact::reference::matches_chat_identity(tx, agent, user, contact)
            .await.map_err(|_| InferenceError::Storage)? {
        return Err(InferenceError::Forbidden);
    }
    Ok(found)
}

/// Resolve a direct Work's reader under the attempt locks acquired by the
/// runtime grant. Conversations and delegated work have separate audiences.
pub(crate) async fn personal_reader(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    work: Uuid,
) -> Result<Option<i32>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT w.requester_user_id FROM public.work w
        JOIN public.agents a ON a.id=w.agent_id AND a.user_id=w.requester_user_id
        WHERE w.id=$1 AND w.agent_id=$2 AND w.requester_agent_id IS NULL
          AND w.parent_id IS NULL AND w.source_work_id IS NULL AND w.goal_id IS NULL
          AND w.project_task_id IS NULL AND w.plan IS NULL AND w.execution_result IS NULL
          AND w.messenger_connection_id IS NULL AND w.messenger_message_id IS NULL
          AND w.message_platform IS NULL AND w.message_group_id IS NULL
          AND NOT EXISTS (SELECT FROM public.conversation_work_links l WHERE l.work_id=w.id)
        FOR SHARE OF w,a",
    )
    .bind(work)
    .bind(agent)
    .fetch_optional(&mut **tx)
    .await
}

/// Retain the identity of the private cache entry, never its media contents.
#[cfg(target_os="linux")]
pub(crate) async fn save_media(tx:&mut Transaction<'_,Postgres>,claim:&WorkClaim,call:&EffectCall,
    proof:&serde_json::Value,key:&crate::core::params::crypto::Encryption)->Result<(),InferenceError>{
    let id=digest((claim.run_id,call.operation_id))?;
    let payload=key.encrypt(&serde_json::json!([id,proof]).to_string());
    let saved=sqlx::query("UPDATE work_attempts SET data=jsonb_set(data,'{native_media}',coalesce(data->'native_media','{}'::jsonb)||jsonb_build_object($2::text,$3::text))
        WHERE id=$1 AND data->'native_mutations' ? $2 AND NOT coalesce(data->'native_media' ? $2,false)")
        .bind(claim.attempt_id).bind(id).bind(payload).execute(&mut **tx).await.map_err(|_|InferenceError::Storage)?;
    if saved.rows_affected()!=1{return Err(InferenceError::Forbidden)}
    Ok(())
}

#[cfg(target_os="linux")]
pub(crate) async fn read_media(tx:&mut Transaction<'_,Postgres>,claim:&WorkClaim,call:&EffectCall,
    key:&crate::core::params::crypto::Encryption)->Result<serde_json::Value,InferenceError>{
    let id=digest((claim.run_id,call.operation_id))?;
    let raw=sqlx::query_scalar::<_,String>("SELECT data->'native_media'->>$2::text FROM work_attempts WHERE work_id=$1 AND data->'native_media' ? $2::text FOR SHARE")
        .bind(claim.work_id).bind(&id).fetch_optional(&mut **tx).await.map_err(|_|InferenceError::Storage)?.ok_or(InferenceError::Forbidden)?;
    let plain=key.decrypt(&raw).map_err(|_|InferenceError::Forbidden)?;
    let (observed,proof):(String,serde_json::Value)=serde_json::from_str(&plain).map_err(|_|InferenceError::Forbidden)?;
    if observed!=id{return Err(InferenceError::Forbidden)}
    Ok(proof)
}
