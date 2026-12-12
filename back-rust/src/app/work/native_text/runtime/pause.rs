//! An active manual pause first revokes the running generation. Its Work
//! lease is released only after the inference has settled its own accounting.
use super::*;

pub(super) async fn park(
    tx: &mut Tx<'_>,
    store: &InferenceStore,
    work: &OwnedWork,
    run: &NativeRun,
    user: i32,
) -> Result<bool, InferenceError> {
    if !work.paused
        || work.cancelled
        || work.deleted
        || work.status != "EXEC"
        || work.planned_leaf
        || work.chat_work
        || !work.matching_binding
        || run.dispatch.is_some()
        || run.claim.driver != WorkDriver::Internal
    {
        return Ok(false);
    }
    let Some((request, authority, status, result)) = store
        .terminal_in(tx, run.inference_id)
        .await
        .map_err(storage)?
    else {
        return Ok(!work.expired);
    };
    let request: InferenceRequest = serde_json::from_value(request).map_err(storage)?;
    if !run.claim.permits(&request)
        || !same_operation(&authority, run, work.lease_token)
        || authority.requester_user_id != work.requester_user_id
        || result.cost < 0.
        || !(run.base_cost + result.cost).is_finite()
    {
        return Ok(false);
    }
    // A provider reply arriving after the pause cannot finish the Work.
    let receipt = json!({"run_id":run.claim.run_id,"status":status});
    if work
        .acknowledged
        .as_ref()
        .is_some_and(|saved| *saved != receipt)
    {
        return Ok(false);
    }
    sqlx::query(
        "UPDATE public.work_attempts SET data=jsonb_set(data,ARRAY[$2::text],
          COALESCE(data->$2,'{}'::jsonb)||jsonb_build_object($3::text,$4::jsonb)) WHERE id=$1",
    )
    .bind(work.attempt_id)
    .bind(execution::RECEIPT_KEY)
    .bind(run.inference_id.to_string())
    .bind(receipt)
    .execute(&mut **tx)
    .await
    .map_err(storage)?;
    close_attempt(tx, work, "CANCELLED", result.cost, None).await?;
    let changed = sqlx::query(
        "UPDATE public.work SET status='DISPATCH',lease_token=NULL,lease_expires_at=NULL,
          cost=$3,next_attempt_at=NULL,revision=revision+1,updated_at=clock_timestamp(),
          data=(data-'_agent_run_identity')||jsonb_build_object('native_retry',$4::jsonb)
         WHERE id=$1 AND lease_token=$2 AND paused AND NOT cancel_requested AND status='EXEC'",
    )
    .bind(work.work_id)
    .bind(work.lease_token)
    .bind(run.base_cost + result.cost)
    .bind(json!({"previous_attempt":work.attempt_id,"requested_by":user}))
    .execute(&mut **tx)
    .await
    .map_err(storage)?;
    if changed.rows_affected() != 1 {
        return Err(InferenceError::Forbidden);
    }
    crate::core::websocket::notify(tx, "task.update", None, json!({"id":work.work_id}))
        .await
        .map_err(storage)?;
    Ok(true)
}
