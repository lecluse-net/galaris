//! A lost observer may reclaim the same managed actor, never create it again.
//! Only the authorization service can validate the original sealed credential.
use super::*;
use sha2::{Digest, Sha256};

pub(super) async fn save(
    tx: &mut Tx<'_>,
    attempt: Uuid,
    key: &Encryption,
    secret: &str,
) -> Result<(), sqlx::Error> {
    let checkpoint = json!({
        "schema_version":1,"driver_code":DRIVER,"runtime_run_id":hex::encode(Sha256::digest(secret.as_bytes())),
        "status":"running","data":{"version":1,"run_context":key.encrypt(secret),"cursor":{}}
    });
    sqlx::query("UPDATE public.work_attempts SET data=data||jsonb_build_object('agent_checkpoint',$2::jsonb) WHERE id=$1")
        .bind(attempt).bind(checkpoint).execute(&mut **tx).await?;
    Ok(())
}

pub(super) async fn reclaim(
    tx: &mut Tx<'_>,
    work: Uuid,
    attempt: &Attempt,
    key: &Encryption,
) -> Result<Option<(Attempt, String)>, sqlx::Error> {
    use sqlx::Acquire;
    let Some(token) = attempt.held.target.principal else {
        return Ok(None);
    };
    let checkpoint = sqlx::query_scalar::<_, Value>(
        "SELECT data->'agent_checkpoint' FROM public.work_attempts
        WHERE id=$1 AND data ? 'agent_checkpoint' AND data ? 'native_runtime_grant' FOR UPDATE",
    )
    .bind(attempt.id)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(row) = checkpoint else {
        return Ok(None);
    };
    if row["schema_version"] != 1
        || row["driver_code"] != DRIVER
        || row["data"]["version"] != 1
        || !matches!(row["status"].as_str(), Some("running" | "interrupted"))
    {
        return Ok(None);
    }
    let Some(secret) = row["data"]["run_context"]
        .as_str()
        .and_then(|cipher| key.decrypt(cipher).ok())
    else {
        return Ok(None);
    };
    if row["runtime_run_id"] != hex::encode(Sha256::digest(secret.as_bytes())) {
        return Ok(None);
    }
    // Rotate the observation lease under both owner locks. Failure rolls
    // back both updates before the original expired attempt is settled.
    let mut next = tx.begin().await?;
    let lease = Uuid::new_v4();
    sqlx::query("UPDATE public.work_attempts SET lease_token=$2,data=jsonb_set(data,'{agent_checkpoint,status}',to_jsonb('running'::text)) WHERE id=$1")
        .bind(attempt.id)
        .bind(lease)
        .execute(&mut *next)
        .await?;
    sqlx::query("UPDATE public.work SET lease_token=$2,lease_expires_at=clock_timestamp()+make_interval(secs=>$3::integer)
        WHERE id=$1 AND lease_token=$4 AND (lease_expires_at<=clock_timestamp() OR $5)")
        .bind(work).bind(lease).bind(LEASE_SECONDS).bind(attempt.lease).bind(attempt.resume).execute(&mut *next).await?;
    let Some(current) = lock(&mut next, work).await? else {
        return Ok(None);
    };
    if current.lease != lease
        || current.id != attempt.id
        || runtime_grants::resolve(&mut next, key, &secret, current.held.context.agent, token)
            .await?
            .is_none()
    {
        return Ok(None);
    }
    next.commit().await?;
    Ok(Some((current, secret)))
}

/// Only an explicit human retry can start another actor. The previous grant
/// must be closed and cancellation confirmed by the original runtime first.
pub(in crate::app::orchestration::work) async fn retry_external(
    tx: &mut Tx<'_>,
    store: &InferenceStore,
    scope: crate::app::orchestration::work::native_read::Scope,
    role: Option<i32>,
    work: Uuid,
    expected: i32,
    key: Option<&Encryption>,
) -> Result<bool, LaunchError> {
    #[derive(sqlx::FromRow)]
    struct Previous {
        id: Uuid,
        run: Uuid,
        number: i32,
        revision: i32,
        objective: String,
        media: String,
        eligible: bool,
        reservation: sqlx::types::Json<Reservation>,
    }
    let Some(old)=sqlx::query_as::<_,Previous>("SELECT a.id,(a.data#>>'{agent_run,request_run_id}')::uuid AS run,a.attempt_number AS number,w.revision,coalesce(w.objective,'') AS objective,w.objective_media_type AS media,
 a.data->'native_external' AS reservation,coalesce(w.status='ERROR' AND a.status='ERROR' AND a.finished_at IS NOT NULL AND a.data->'external_stopped'='true'::jsonb
 AND NOT w.ai AND w.parent_id IS NULL AND w.goal_id IS NULL AND NOT w.paused AND NOT w.cancel_requested
 AND w.lease_token IS NULL AND w.lease_owner IS NULL AND w.effort='standard'
 AND a.data#>>'{agent_checkpoint,status}'='outcome_unknown'
 AND EXISTS(SELECT FROM public.runtime_run_grants r WHERE to_jsonb(r.id)=a.data->'native_runtime_grant' AND r.attempt_key=a.id AND NOT r.active)
 AND NOT EXISTS(SELECT FROM public.runtime_run_grants r WHERE r.context_key='work:'||w.id::text AND r.active)
 AND NOT EXISTS(SELECT FROM public.work_amendments m WHERE m.work_id=w.id),false) AS eligible
 FROM public.work w JOIN public.work_attempts a ON a.work_id=w.id AND a.attempt_number=w.attempt_count
 JOIN public.agents g ON g.id=w.agent_id AND g.deleted_at IS NULL
 WHERE w.id=$1 AND w.deleted_at IS NULL AND a.worker_id=$2 AND a.data ? 'native_external' AND (g.user_id=$3 OR $4)
 FOR NO KEY UPDATE OF w,a FOR SHARE OF g")
 .bind(work).bind(WORKER).bind(scope.user).bind(scope.global).fetch_optional(&mut **tx).await? else{return Ok(false)};
    if old.revision != expected {
        return Err(LaunchError::Conflict);
    }
    if !old.eligible {
        return Err(LaunchError::Unsupported);
    }
    let mut held = old.reservation.0;
    if !held.restore(tx, work, old.run).await?
        || held.context.agent_api
        || held.context.chat_link.is_some()
        || held.target.principal.is_none()
        || plain_objective(&old.objective, &old.media).as_deref() != Some(held.prompt.as_str())
    {
        return Err(LaunchError::Unsupported);
    }
    held.context.actor = scope.user;
    held.context.role = role;
    capacity(tx, work, held.context.agent, held.context.owner).await?;
    let attempt = Uuid::new_v4();
    let lease = Uuid::new_v4();
    let number = old.number.checked_add(1).ok_or(LaunchError::Conflict)?;
    let run = Uuid::new_v4();
    let identity = json!({"schema_version":"galaris.agent-run-identity/v1","work_id":work,"attempt_id":attempt,"request_run_id":run,"driver_code":DRIVER,"effort":"standard","execution_target":{"metadata":{"streams_ai_messages":false}}});
    let marker = profile::admit(store, tx, work, attempt, lease, run, &held).await?;
    sqlx::query("UPDATE public.work SET status='EXEC',attempt_count=$2,lease_owner=$3,lease_token=$4,lease_expires_at=clock_timestamp()+make_interval(secs=>$5::integer),
 execution_result=NULL,feedback=NULL,last_error=NULL,next_attempt_at=NULL,consecutive_failures=0,updated_by=$6,updated_at=clock_timestamp(),revision=revision+1,
 data=coalesce(data,'{}')||jsonb_build_object('_agent_run_identity',$7::jsonb) WHERE id=$1")
 .bind(work).bind(number).bind(WORKER).bind(lease).bind(LEASE_SECONDS).bind(scope.user).bind(&identity).execute(&mut **tx).await?;
    sqlx::query("INSERT INTO public.work_attempts(id,work_id,attempt_number,phase,status,worker_id,lease_token,data) VALUES($1,$2,$3,'DISPATCH','CLAIMED',$4,$5,$6)")
 .bind(attempt).bind(work).bind(number).bind(WORKER).bind(lease).bind(json!({"agent_run":identity,"native_external":marker,"retry_of":old.id})).execute(&mut **tx).await?;
    let current = lock(tx, work).await?.ok_or(LaunchError::Conflict)?;
    if authorized(tx, work, &current, key).await?.is_none() {
        return Err(LaunchError::Forbidden);
    }
    Ok(true)
}
