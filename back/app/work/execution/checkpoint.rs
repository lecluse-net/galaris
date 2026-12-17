//! Seal Work effects under the current attempt and lease.
use super::{InferenceError, Postgres, Transaction, Uuid, WaitingTool, WorkClaim, json};
use crate::core::params::crypto::Encryption;
use crate::app::mcp::native::ToolReceipt;

pub(crate) const MAX_TRANSCRIPT_BYTES: usize = 4_000_000;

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
    if text.len() > MAX_TRANSCRIPT_BYTES {
        return Err(InferenceError::BudgetExhausted);
    }
    let effects = receipts.iter().map(|read| json!({
        "operation_id":read.call.operation_id,"turn_id":read.call.turn_id,
        "tool_name":read.call.tool_name,"rejected":read.rejected,
        "request_id":read.approval,"policy":read.call.policy,
    })).collect::<Vec<_>>();
    let mut proof = json!({"effects":effects,"record":key.encrypt(&text)});
    if let Some(record) = recovery(&text)? {
        proof["recovery"] = json!(record);
    }
    let written = sqlx::query(
        "UPDATE public.work_attempts a SET data=(data-'native_wait')||jsonb_build_object('native_tools',$3::jsonb)
         WHERE a.id=$1 AND a.lease_token=$2 AND a.status='CLAIMED' AND a.finished_at IS NULL
           AND a.data->'call_recovery' IS NULL AND NOT a.data ? 'native_pending_effect'
           AND EXISTS(SELECT FROM public.work w WHERE w.id=a.work_id AND w.lease_token=$2
               AND w.status='EXEC' AND NOT w.cancel_requested AND NOT w.paused
               AND w.lease_expires_at>clock_timestamp())",
    ).bind(claim.attempt_id).bind(lease).bind(proof)
        .execute(&mut **tx).await.map_err(|_|InferenceError::Storage)?;
    if written.rows_affected() != 1 {
        return Err(InferenceError::Forbidden);
    }
    Ok(())
}

type Tx<'a> = Transaction<'a, Postgres>;

/// Park the sealed approval under this inference's lease.
pub(crate) async fn save_wait(
    tx: &mut Tx<'_>,
    held: &WaitingTool,
    key: &Encryption,
) -> Result<(), InferenceError> {
    let text = serde_json::to_string(held).map_err(|_| InferenceError::Storage)?;
    if text.len() > 4_000_000 {
        return Err(InferenceError::BudgetExhausted);
    }
    let waiting = json!({"request_id":held.request_id,"record":key.encrypt(&text)});
    let changed = sqlx::query(
        "UPDATE public.work_attempts SET data=data||jsonb_build_object('native_wait',$2::jsonb)
         WHERE id=$1 AND NOT(data ? 'native_wait' OR data ? 'call_recovery') AND lease_token=$3
           AND data#>'{native_text,inference_id}'=to_jsonb($4::uuid)",
    )
    .bind(held.claim.attempt_id)
    .bind(waiting)
    .bind(held.lease_token)
    .bind(held.inference_id)
    .execute(&mut **tx)
    .await
    .map_err(|_| InferenceError::Storage)?;
    if changed.rows_affected() != 1 {
        return Err(InferenceError::Forbidden);
    }
    Ok(())
}
