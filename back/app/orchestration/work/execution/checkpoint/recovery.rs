//! Authorize resumption at its historical source, then persist effects
//! only under the current attempt. The caller verifies every live grant.
use super::{InferenceError, Kind, Tx, Uuid, Value, WorkClaim, stage};

pub(crate) async fn resume_markers(
    tx: &mut Tx<'_>,
    work: Uuid,
    attempt: Uuid,
) -> Result<Option<(Option<Uuid>, Option<Uuid>)>, InferenceError> {
    sqlx::query_as(
        "SELECT (data#>>'{native_wait,request_id}')::uuid,(data->>'native_restore_from')::uuid
         FROM public.work_attempts WHERE id=$1 AND work_id=$2
           AND data ?| ARRAY['native_wait','native_restore_from']",
    )
    .bind(attempt)
    .bind(work)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|_| InferenceError::Storage)
}

pub(crate) async fn pending_input(tx: &mut Tx<'_>, work: Uuid) -> Result<Uuid, InferenceError> {
    sqlx::query_scalar(
        "SELECT (data#>>'{input_request,key}')::uuid FROM public.work
         WHERE id=$1 AND data#>>'{input_request,status}'='pending' FOR SHARE",
    )
    .bind(work)
    .fetch_one(&mut **tx)
    .await
    .map_err(|_| InferenceError::Storage)
}

pub(crate) async fn clear_wait(
    tx: &mut Tx<'_>,
    attempt: Uuid,
    request: Uuid,
) -> Result<(), InferenceError> {
    let cleared = sqlx::query(
        "UPDATE public.work_attempts SET data=data-'native_wait'
         WHERE id=$1 AND data#>'{native_wait,request_id}'=to_jsonb($2::uuid)",
    )
    .bind(attempt)
    .bind(request)
    .execute(&mut **tx)
    .await
    .map_err(|_| InferenceError::Storage)?;
    if cleared.rows_affected() != 1 {
        return Err(InferenceError::Forbidden);
    }
    Ok(())
}

pub(crate) async fn recovery_proof(
    tx: &mut Tx<'_>,
    claim: &WorkClaim,
    lease_token: Uuid,
    predecessor: Uuid,
    run: Uuid,
    interrupted: bool,
) -> Result<Option<Value>, InferenceError> {
    let proof = if interrupted {
        Some(sqlx::query_scalar::<_,Value>(
            "SELECT p.data->'native_tools' FROM public.work_attempts a
             JOIN public.work_attempts p ON p.work_id=a.work_id AND p.id=$4 AND p.attempt_number=a.attempt_number-1
             JOIN public.llm_inferences i ON p.data#>'{native_text,inference_id}'=to_jsonb(i.id)
             WHERE a.id=$1 AND a.work_id=$2 AND a.lease_token=$3 AND a.status='CLAIMED' AND a.finished_at IS NULL
               AND a.data->'native_restore_from'=to_jsonb(p.id) AND a.data->'native_retry_of'=to_jsonb(p.id)
               AND NOT p.data ? 'native_pending_effect'
               AND NOT a.data ?| ARRAY['native_wait','native_pending_effect'] AND ((p.status='ERROR' AND i.status='interrupted')
                  OR (p.status='CANCELLED' AND p.data ? 'native_pause_by'
                      AND i.status IN ('completed','failed','stopped','interrupted')))
               AND i.request->'run_id'=to_jsonb($5::uuid) AND i.authority#>'{origin_claim,claim,attempt_id}'=to_jsonb(p.id)
               AND (p.data->'native_tools'=a.data->'native_tools'
                 OR a.data->'native_tools'=jsonb_build_object(
                   'effects',p.data#>'{native_tools,effects}',
                   'record','restore:v1:'||encode(sha256(convert_to((p.data->'native_tools')::text,'UTF8')),'hex'),
                   'recovery','restore:v1:'||p.id::text))
               FOR SHARE OF p,i")
            .bind(claim.attempt_id).bind(claim.work_id).bind(lease_token).bind(predecessor).bind(run)
            .fetch_optional(&mut **tx).await.map_err(|_|InferenceError::Storage)?.ok_or(InferenceError::Forbidden)?)
    } else {
        sqlx::query_scalar::<_, Option<Value>>(
            "SELECT data->'native_tools' FROM public.work_attempts WHERE id=$1 AND work_id=$2
         AND lease_token=$3 AND status='CLAIMED' AND finished_at IS NULL
         AND data->'native_recovery_call'=to_jsonb($4::uuid)
         AND data#>>'{call_recovery,state}'='accepted' AND NOT data ?| ARRAY['native_wait','native_pending_effect'] FOR SHARE",
        )
        .bind(claim.attempt_id)
        .bind(claim.work_id)
        .bind(lease_token)
        .bind(predecessor)
        .fetch_optional(&mut **tx)
        .await
        .map_err(|_| InferenceError::Storage)?
        .ok_or(InferenceError::Forbidden)?
    };
    Ok(proof)
}

pub(crate) async fn save_context(
    tx: &mut Tx<'_>,
    claim: &WorkClaim,
    lease: Uuid,
    sealed: String,
) -> Result<(), InferenceError> {
    save_active(tx, claim, lease, "native_context", Value::String(sealed)).await
}

pub(crate) async fn save_restored_tools(
    tx: &mut Tx<'_>,
    claim: &WorkClaim,
    lease: Uuid,
    proof: Value,
) -> Result<(), InferenceError> {
    let proof = stage(tx, claim, lease, Kind::Tools, proof).await?;
    save_active(tx, claim, lease, Kind::Tools.field(), proof).await
}

async fn save_active(
    tx: &mut Tx<'_>,
    claim: &WorkClaim,
    lease: Uuid,
    field: &str,
    value: Value,
) -> Result<(), InferenceError> {
    let changed = sqlx::query(
        "UPDATE public.work_attempts SET data=jsonb_set(data,ARRAY[$4::text],$3::jsonb)
         WHERE id=$1 AND lease_token=$2 AND work_id=$5 AND status='CLAIMED' AND finished_at IS NULL",
    )
    .bind(claim.attempt_id)
    .bind(lease)
    .bind(value)
    .bind(field)
    .bind(claim.work_id)
    .execute(&mut **tx)
    .await
    .map_err(|_| InferenceError::Storage)?;
    if changed.rows_affected() != 1 {
        return Err(InferenceError::Forbidden);
    }
    Ok(())
}
