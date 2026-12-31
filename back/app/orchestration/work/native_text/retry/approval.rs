//! Re-admit a suspended tool proposal under a new Work lease, retaining its
//! original run and model call. Services remains authoritative for the answer.
use super::*;
use crate::app::orchestration::work::execution::checkpoint::{self, Kind};

pub(in crate::app::orchestration::work) async fn wake(
    pool: &PgPool,
    cursor: &mut Option<Uuid>,
) -> Result<(), LaunchError> {
    // Rotate pending rows through the bounded poll so a slow answer cannot
    // prevent later approvals, revocations and expirations from progressing.
    for _ in 0..32 {
        let mut tx = pool.begin().await?;
        let Some((id,request))=sqlx::query_as::<_,(Uuid,Uuid)>(r#"SELECT t.id,(p.data#>>'{native_wait,request_id}')::uuid
          FROM public.work t JOIN public.work_attempts p ON p.work_id=t.id
             AND p.attempt_number=t.attempt_count AND p.status='WAITING_APPROVAL' AND p.worker_id=$1
          WHERE t.status='DISPATCH' AND t.lease_owner=$1 AND t.lease_token IS NULL
            AND NOT t.cancel_requested AND t.deleted_at IS NULL AND t.paused
            AND t.data->'pause_reasons'='["approval"]'::jsonb
            AND t.data#>'{native_retry,previous_attempt}'=to_jsonb(p.id)
            AND pg_input_is_valid(p.data#>>'{native_wait,request_id}','uuid')
            AND t.data->'authorization_requests'=jsonb_build_array(p.data#>'{native_wait,request_id}')
            AND ($2::uuid IS NULL OR t.id>$2)
          ORDER BY t.id LIMIT 1 FOR NO KEY UPDATE OF t SKIP LOCKED"#)
            .bind(WORKER).bind(*cursor).fetch_optional(&mut *tx).await? else {*cursor=None;break};
        *cursor = Some(id);
        if !crate::app::mcp::native::pending(&mut tx, request).await? {
            sqlx::query("UPDATE public.work SET paused=false,data=data-'pause_reasons'-'authorization_requests',
                execution_result=NULL,next_attempt_at=clock_timestamp(),updated_at=clock_timestamp(),revision=revision+1
                WHERE id=$1").bind(id).execute(&mut *tx).await?;
            crate::core::websocket::notify(&mut tx, "task.update", None, json!({"id":id})).await?;
        }
        tx.commit().await?;
    }
    Ok(())
}

pub(super) async fn transfer(
    tx: &mut Tx<'_>,
    run: &NativeRun,
    previous: Uuid,
    lease: Uuid,
    waiting: Value,
    requester: i32,
    encryption: Option<&Encryption>,
) -> Result<execution::WaitingTool, LaunchError> {
    let key = encryption.ok_or(LaunchError::Unsupported)?;
    let proof = checkpoint::read(tx, run.claim.work_id, previous, Kind::Wait, &waiting).await?;
    let text = key
        .decrypt(proof["record"].as_str().ok_or(LaunchError::Unsupported)?)
        .map_err(|_| LaunchError::Unsupported)?;
    let mut held: execution::WaitingTool =
        serde_json::from_str(&text).map_err(|_| LaunchError::Unsupported)?;
    if held.requester != requester
        || held.claim.attempt_id != previous
        || waiting["request_id"] != json!(held.request_id)
    {
        return Err(LaunchError::Unsupported);
    }
    held.claim.attempt_id = run.claim.attempt_id;
    if json!(held.claim) != json!(run.claim) {
        return Err(LaunchError::Unsupported);
    }
    let old_lease = held.lease_token;
    let old_inference = held.inference_id;
    held.inference_id = run.inference_id;
    held.lease_token = lease;
    // The turn is needed to authorize the replacement inference. The new
    // encrypted record is bound to that inference immediately after admission.
    let changed=sqlx::query("UPDATE public.work_attempts a SET data=a.data||jsonb_build_object(
        'native_approval_of',$3::uuid) FROM public.work_attempts p
        WHERE a.id=$1 AND a.lease_token=$2 AND a.status='CLAIMED' AND a.data->'native_retry_of'=to_jsonb(p.id)
          AND p.id=$4 AND p.work_id=a.work_id AND p.status='WAITING_APPROVAL' AND p.data->'native_wait'=$5::jsonb
          AND p.lease_token=$6 AND p.data#>'{native_text,inference_id}'=to_jsonb($7::uuid)")
        .bind(run.claim.attempt_id).bind(lease).bind(held.call.turn_id).bind(previous)
        .bind(waiting).bind(old_lease).bind(old_inference).execute(&mut **tx).await?;
    if changed.rows_affected() != 1 {
        return Err(LaunchError::Unsupported);
    }
    Ok(held)
}
