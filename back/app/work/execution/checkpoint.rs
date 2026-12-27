//! A Work checkpoint is a single immutable unit. Keep the searchable effect
//! identities in SQL and bind both sealed transcripts to those identities.
//! Existing workers and retry predicates expect string fields. A colon cannot
//! occur in the URL-safe base64 used for historical Fernet tokens.
use super::{InferenceError, Postgres, Transaction, Uuid, Value, WaitingTool, WorkClaim, json};
use crate::{app::llm::store::files, core::params::crypto::Encryption};
use crate::app::mcp::native::ToolReceipt;

mod recovery;
pub(crate) use recovery::{
    clear_wait, pending_input, recovery_proof, resume_markers, save_context, save_restored_tools,
};

/// Save one sealed chain for both native execution drivers. Only a driver
/// with a replayable transcript supplies an additional recovery record.
pub(crate) async fn save_tools(
    tx: &mut Tx<'_>,
    claim: &WorkClaim,
    lease: Uuid,
    receipts: &[ToolReceipt],
    key: &Encryption,
    recovery: impl FnOnce(&str) -> Result<Option<String>, InferenceError>,
) -> Result<(), InferenceError> {
    let text = serde_json::to_string(&(claim.work_id, claim.attempt_id, claim.run_id, receipts))
        .map_err(|_| InferenceError::Storage)?;
    let effects = receipts.iter().map(|read| json!({
        "operation_id":read.call.operation_id,"turn_id":read.call.turn_id,
        "tool_name":read.call.tool_name,"rejected":read.rejected,
        "request_id":read.approval,"policy":read.call.policy,
    })).collect::<Vec<_>>();
    let mut proof = json!({"effects":effects,"record":key.encrypt(&text)});
    if let Some(record) = recovery(&text)? {
        proof["recovery"] = json!(record);
    }
    let proof = stage(tx, claim, lease, Kind::Tools, proof).await?;
    let written = sqlx::query(
        "UPDATE public.work_attempts a SET data=(data-'native_wait')||jsonb_build_object(
            'native_tools',$3::jsonb,'runtime_activity',jsonb_build_object('run_id',$4::uuid,'at',clock_timestamp()))
         WHERE a.id=$1 AND a.lease_token=$2 AND a.status='CLAIMED' AND a.finished_at IS NULL
           AND a.data->'call_recovery' IS NULL AND NOT a.data ? 'native_pending_effect'
           AND EXISTS(SELECT FROM public.work w WHERE w.id=a.work_id AND w.lease_token=$2
               AND w.status='EXEC' AND NOT w.cancel_requested AND NOT w.paused
               AND w.lease_expires_at>clock_timestamp())",
    ).bind(claim.attempt_id).bind(lease).bind(proof).bind(claim.run_id)
        .execute(&mut **tx).await.map_err(|_|InferenceError::Storage)?;
    if written.rows_affected() != 1 {
        return Err(InferenceError::Forbidden);
    }
    // Both execution drivers publish the committed checkpoint. Subscribers
    // re-read the authorized Work activity, including settled tool steps.
    crate::app::work::control::publish(tx, claim.work_id)
        .await
        .map_err(|_| InferenceError::Storage)
}

const PREFIX: &str = "run_file:v1:";
type Tx<'a> = Transaction<'a, Postgres>;

#[derive(Clone, Copy)]
pub(crate) enum Kind {
    Wait,
    Tools,
}

impl Kind {
    fn field(self) -> &'static str {
        match self {
            Self::Wait => "native_wait",
            Self::Tools => "native_tools",
        }
    }
}

struct Owner {
    inference: Uuid,
    run: Uuid,
    private: bool,
    binding: Value,
}

/// Authorize the exact SQL reference on read or the active lease on write.
/// A Work admitted without native_text identifies its inference through the
/// physical call that produced the last operation, never through a file name.
async fn owner(
    tx: &mut Tx<'_>,
    work: Uuid,
    attempt: Uuid,
    kind: Kind,
    proof: &Value,
    lease: Option<Uuid>,
) -> Result<Owner, InferenceError> {
    let turn = proof["effects"]
        .as_array()
        .and_then(|rows| rows.last())
        .and_then(|last| last["turn_id"].as_str());
    let (inference, run, private) = sqlx::query_as::<_, (Uuid, Uuid, bool)>(
        "SELECT i.id,(i.request->>'run_id')::uuid,i.request ? 'run_file'
         FROM public.work_attempts a JOIN public.llm_inferences i ON i.id=COALESCE(
             (a.data#>>'{native_text,inference_id}')::uuid,
             (SELECT t.inference_id FROM public.llm_calls c
              JOIN public.llm_inference_attempts t ON t.id=c.inference_attempt_id
              WHERE c.id=$3::text::uuid AND c.work_attempt_id=a.id AND c.work_id=a.work_id))
         WHERE a.id=$1 AND a.work_id=$2 AND i.request->>'purpose'='agent.exec'
           AND i.request#>>'{origin,kind}'='work'
           AND i.request#>'{origin,work_id}'=to_jsonb(a.work_id)
           AND i.request#>'{origin,attempt_id}'=to_jsonb(a.id)
           AND i.request->'run_id'=a.data#>'{agent_run,request_run_id}'
           AND i.authority->>'source_kind'='work' AND i.authority->'source_id'=to_jsonb(a.work_id)
           AND i.authority#>'{origin_claim,inference_id}'=to_jsonb(i.id)
           AND i.authority#>'{origin_claim,lease_token}'=to_jsonb(a.lease_token)
           AND i.authority#>'{origin_claim,claim,attempt_id}'=to_jsonb(a.id)
           AND i.authority#>'{origin_claim,claim,work_id}'=to_jsonb(a.work_id)
           AND i.authority#>'{origin_claim,claim,run_id}'=i.request->'run_id'
           AND CASE WHEN $4::uuid IS NULL THEN a.data->($5::text)=$6::jsonb
                    ELSE a.lease_token=$4 AND a.status='CLAIMED' AND a.finished_at IS NULL END",
    )
    .bind(attempt)
    .bind(work)
    .bind(turn)
    .bind(lease)
    .bind(kind.field())
    .bind(lease.is_none().then_some(proof))
    .fetch_optional(&mut **tx)
    .await
    .map_err(|_| InferenceError::Storage)?
    .ok_or(InferenceError::Forbidden)?;
    let binding = json!({"work": work, "attempt": attempt, "run": run,
                         "inference": inference, "kind": kind.field()});
    Ok(Owner {
        inference,
        run,
        private,
        binding,
    })
}

fn compact(mut proof: Value, digest: &str) -> Result<Value, InferenceError> {
    for field in ["record", "recovery"] {
        if field == "recovery" && proof.get(field).is_none() {
            continue;
        }
        let token = proof[field].as_str().ok_or(InferenceError::Forbidden)?;
        if token.is_empty() || token.contains(':') {
            return Err(InferenceError::Forbidden);
        }
        proof[field] = json!(format!("{PREFIX}{field}:{digest}"));
    }
    Ok(proof)
}

pub(crate) async fn read(
    tx: &mut Tx<'_>,
    work: Uuid,
    attempt: Uuid,
    kind: Kind,
    proof: &Value,
) -> Result<Value, InferenceError> {
    let record = proof["record"].as_str().ok_or(InferenceError::Forbidden)?;
    if !record.contains(':') {
        // The caller still authenticates and validates the sealed legacy
        // record, including its original Work, attempt, run and receipts.
        if proof["recovery"].as_str().is_some_and(|s| s.contains(':')) {
            return Err(InferenceError::Forbidden);
        }
        return Ok(proof.clone());
    }
    let digest = record
        .strip_prefix(PREFIX)
        .and_then(|s| s.strip_prefix("record:"))
        .ok_or(InferenceError::Forbidden)?;
    let owner = owner(tx, work, attempt, kind, proof, None).await?;
    if !owner.private {
        return Err(InferenceError::Forbidden);
    }
    let mut blob = files::read_blob(owner.inference, &json!({"run_file":digest}))
        .await
        .map_err(|_| InferenceError::Storage)?;
    if blob["binding"] != owner.binding || compact(blob["proof"].clone(), digest)? != *proof {
        return Err(InferenceError::Forbidden);
    }
    Ok(blob["proof"].take())
}

/// Authenticate the immutable checkpoint. Runtime reuse also requires
/// reauthorizing each operation under its current execution lease.
pub(crate) async fn open_tools(
    tx: &mut Tx<'_>,
    work_id: Uuid,
    attempt_id: Uuid,
    run_id: Uuid,
    proof: &Value,
    key: &Encryption,
) -> Result<Vec<ToolReceipt>, InferenceError> {
    let proof = read(tx, work_id, attempt_id, Kind::Tools, proof).await?;
    let sealed = proof["record"].as_str().ok_or(InferenceError::Forbidden)?;
    let text = key.decrypt(sealed).map_err(|_| InferenceError::Forbidden)?;
    let (work, attempt, run, receipts): (Uuid, Uuid, Uuid, Vec<ToolReceipt>) =
        serde_json::from_str(&text).map_err(|_| InferenceError::Forbidden)?;
    if (work, attempt, run) != (work_id, attempt_id, run_id) || receipts.is_empty() {
        return Err(InferenceError::Forbidden);
    }
    Ok(receipts)
}

pub(crate) async fn supervised_tools(
    tx: &mut Tx<'_>,
    work: Uuid,
    attempt: Uuid,
    run: Uuid,
    agent: i32,
    key: &Encryption,
) -> Result<Vec<ToolReceipt>, InferenceError> {
    let proof: Option<Value> = sqlx::query_scalar(
        "SELECT a.data->'native_tools' FROM public.work_attempts a
         JOIN public.work w ON w.id=a.work_id AND w.agent_id=$4 AND w.deleted_at IS NULL
         WHERE a.id=$2 AND a.work_id=$1 AND a.data ? 'native_tools'
           AND a.data#>'{agent_run,request_run_id}'=to_jsonb($3::uuid)",
    )
    .bind(work)
    .bind(attempt)
    .bind(run)
    .bind(agent)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|_| InferenceError::Storage)?;
    match proof {
        None => Ok(Vec::new()),
        Some(proof) => open_tools(tx, work, attempt, run, &proof, key).await,
    }
}

pub(crate) async fn stage(
    tx: &mut Tx<'_>,
    claim: &WorkClaim,
    lease: Uuid,
    kind: Kind,
    mut proof: Value,
) -> Result<Value, InferenceError> {
    let owner = owner(
        tx,
        claim.work_id,
        claim.attempt_id,
        kind,
        &proof,
        Some(lease),
    )
    .await?;
    if owner.run != claim.run_id {
        return Err(InferenceError::Forbidden);
    }
    if !owner.private {
        if matches!(kind, Kind::Wait)
            && let Some(fields) = proof.as_object_mut()
        {
            fields.remove("target");
        }
        return Ok(proof);
    }
    let blob = json!({"binding":owner.binding,"proof":proof});
    let reference = files::write_blob(owner.inference, &blob)
        .await
        .map_err(|_| InferenceError::Storage)?;
    compact(
        proof,
        reference["run_file"]
            .as_str()
            .ok_or(InferenceError::Storage)?,
    )
}

/// Initial parking and approval transfer both publish under the new
/// inference's lease, in the same transaction as the Work transition.
pub(crate) async fn save_wait(
    tx: &mut Tx<'_>,
    held: &WaitingTool,
    key: &Encryption,
) -> Result<(), InferenceError> {
    let text = serde_json::to_string(held).map_err(|_| InferenceError::Storage)?;
    // Include the bounded review metadata in the immutable proof so a
    // substituted operation or target cannot pass checkpoint verification.
    let target = crate::app::mcp::native::conversation_approval::work_target(&held.call);
    let waiting = json!({"request_id":held.request_id,"record":key.encrypt(&text),"target":target,
        "operation_id":held.call.operation_id,"turn_id":held.call.turn_id});
    let waiting = stage(tx, &held.claim, held.lease_token, Kind::Wait, waiting).await?;
    let changed = sqlx::query(
        "UPDATE public.work_attempts SET data=data||jsonb_build_object(
            'native_wait',$2::jsonb,'runtime_activity',jsonb_build_object(
               'run_id',$5::uuid,'at',clock_timestamp(),
               'approval',EXISTS(SELECT FROM public.service_action_authorizations
                                 WHERE id=$6 AND status='pending')))
         WHERE id=$1 AND NOT(data ? 'native_wait' OR data ? 'call_recovery') AND lease_token=$3
           AND data#>'{native_text,inference_id}'=to_jsonb($4::uuid)",
    )
    .bind(held.claim.attempt_id)
    .bind(waiting)
    .bind(held.lease_token)
    .bind(held.inference_id)
    .bind(held.claim.run_id)
    .bind(held.request_id)
    .execute(&mut **tx)
    .await
    .map_err(|_| InferenceError::Storage)?;
    if changed.rows_affected() != 1 {
        return Err(InferenceError::Forbidden);
    }
    crate::app::work::control::publish(tx, held.claim.work_id)
        .await
        .map_err(|_| InferenceError::Storage)
}

/// A live batch is sealed by Inference instead of native_wait. Keep only its
/// waiting state on the attempt. The next tool checkpoint replaces it.
pub(crate) async fn mark_approval_batch(
    tx: &mut Tx<'_>,
    claim: &WorkClaim,
    lease: Uuid,
    inference: Uuid,
) -> Result<(), InferenceError> {
    let written = sqlx::query(
        "UPDATE public.work_attempts SET data=data||jsonb_build_object('runtime_activity',
             jsonb_build_object('run_id',$4::uuid,'at',clock_timestamp(),'approval',true))
         WHERE id=$1 AND lease_token=$2 AND status='CLAIMED' AND finished_at IS NULL
           AND data#>'{native_text,inference_id}'=to_jsonb($3::uuid)
           AND data#>'{agent_run,request_run_id}'=to_jsonb($4::uuid)",
    )
    .bind(claim.attempt_id)
    .bind(lease)
    .bind(inference)
    .bind(claim.run_id)
    .execute(&mut **tx)
    .await
    .map_err(|_| InferenceError::Storage)?;
    if written.rows_affected() != 1 {
        return Err(InferenceError::Forbidden);
    }
    crate::app::work::control::publish(tx, claim.work_id)
        .await
        .map_err(|_| InferenceError::Storage)
}

/// A successful process_start is already a committed service effect. Park
/// only on the exact coordinator created for it, never on a URI supplied
/// by the model or an unrelated Work's pending request.
pub(crate) async fn process_wait(
    tx: &mut Tx<'_>,
    claim: &WorkClaim,
    receipt: &ToolReceipt,
) -> Result<Option<Uuid>, InferenceError> {
    if receipt.rejected
        || receipt.call.tool_name != "process_start"
        || receipt.call.arguments.get("wait_for_completion") != Some(&Value::Bool(true))
    {
        return Ok(None);
    }
    let content = match receipt.content.as_str() {
        Some(text) => serde_json::from_str(text).map_err(|_| InferenceError::Storage)?,
        None => receipt.content.clone(),
    };
    let run: Uuid =
        serde_json::from_value(content["run_id"].clone()).map_err(|_| InferenceError::Storage)?;
    let child: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM public.work WHERE parent_id=$1 AND source_work_id=$1
           AND agent_id=$2 AND NOT ai AND data#>>'{awaiting_reply,kind}'='process'
           AND data#>'{awaiting_reply,run_id}'=to_jsonb($3::uuid)
           AND deleted_at IS NULL AND status NOT IN ('SUCCESS','ERROR') FOR SHARE",
    )
    .bind(claim.work_id)
    .bind(claim.agent_id)
    .bind(run)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|_| InferenceError::Storage)?;
    if let Some(id) = child {
        let written = sqlx::query(
            "UPDATE public.work_attempts SET data=data||jsonb_build_object('native_process_wait',$3::uuid)
             WHERE id=$1 AND work_id=$2 AND status='CLAIMED' AND finished_at IS NULL
               AND data#>'{native_tools,effects,-1,operation_id}'=to_jsonb($4::uuid)
               AND NOT data ?| ARRAY['native_wait','native_process_wait']",
        ).bind(claim.attempt_id).bind(claim.work_id).bind(id).bind(receipt.call.operation_id)
            .execute(&mut **tx).await.map_err(|_| InferenceError::Storage)?;
        if written.rows_affected() != 1 {
            return Err(InferenceError::Forbidden);
        }
    }
    Ok(child)
}
