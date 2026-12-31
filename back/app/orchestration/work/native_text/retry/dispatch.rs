//! Reconstruct a completed model decision before reusing its direct EXEC
//! transition. The executor receives a new lease, never a new routing choice.
use super::*;
use crate::app::inference::store::InferenceState;

#[derive(FromRow)]
struct Stored {
    run: Value,
    lease: Uuid,
    receipt: Value,
}

pub(super) async fn recheck(
    tx: &mut Tx<'_>,
    store: &InferenceStore,
    work: &Candidate,
    work_id: Uuid,
    objective: &str,
) -> Result<Uuid, LaunchError> {
    let dispatch = sqlx::query_as::<_, Stored>(
        "SELECT a.data->'native_text' AS run, a.lease_token AS lease,
            a.data#>ARRAY['agent_inference_receipts',a.data#>>'{native_text,inference_id}'] AS receipt
         FROM public.work_attempts a JOIN public.work t ON t.id=a.work_id
         WHERE t.id=$1 AND to_jsonb(a.attempt_number)=COALESCE(t.data->'native_dispatch_number','1'::jsonb) AND a.worker_id=$2 AND a.phase='CREATE'
           AND a.status='SUCCESS' AND a.finished_at IS NOT NULL AND NOT a.retryable
           AND t.dispatch_result#>'{decision_inference,attempt_id}'=to_jsonb(a.id)
           AND a.data#>'{native_text,claim,attempt_id}'=to_jsonb(a.id)
           AND a.data#>'{native_text,inference_id}'=t.dispatch_result#>'{decision_inference,inference_id}'
           AND a.data#>'{agent_run,request_run_id}'=t.dispatch_result#>'{decision_inference,run_id}'
           AND a.data#>>'{agent_run,work_step}'='dispatch'
           AND a.data#>ARRAY['agent_inference_receipts',a.data#>>'{native_text,inference_id}'] IS NOT NULL
           FOR SHARE OF a")
       .bind(work_id).bind(WORKER).fetch_optional(&mut **tx).await?.ok_or(LaunchError::Forbidden)?;
    let mut run: NativeRun =
        serde_json::from_value(dispatch.run).map_err(|_| LaunchError::Forbidden)?;
    run.restore_dispatch(tx, work_id).await?;
    let decision = run.dispatch.as_ref().ok_or(LaunchError::Forbidden)?;
    let (request, authority, status, result) = store
        .terminal_in(tx, run.inference_id)
        .await
        .map_err(|_| LaunchError::Inference(InferenceError::Storage))?
        .ok_or(LaunchError::Forbidden)?;
    let request = serde_json::from_value(request).map_err(|_| LaunchError::Forbidden)?;
    if status != InferenceState::Completed
        || !result.success
        || run.claim.work_id != work_id
        || run.claim.agent_id != work.agent_id
        || decision.executor.prompt != objective
        || !run.claim.permits_step(&request, WorkStep::Dispatch)
        || !runtime::same_operation(&authority, &run, dispatch.lease)
        || authority.requester_user_id != work.requester
        || dispatch.receipt != json!({"run_id":run.claim.run_id,"status":status})
        || decision.targets.as_ref() != Some(&catalog::dispatch_targets(tx, work.agent_id).await?)
    {
        return Err(LaunchError::Forbidden);
    }
    let (Some(mut projection), None) =
        runtime::dispatch_projection(&run, decision, &result, dispatch.lease, None, false)
    else {
        return Err(LaunchError::Forbidden);
    };
    crate::app::orchestration::work::result_content::compact(tx, work_id, run.inference_id, &mut projection).await?;
    let matching: bool =
        sqlx::query_scalar("SELECT dispatch_result=$2 FROM public.work WHERE id=$1")
            .bind(work_id)
            .bind(projection)
            .fetch_one(&mut **tx)
            .await?;
    if !matching {
        return Err(LaunchError::Forbidden);
    }
    Ok(run.inference_id)
}
