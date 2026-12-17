//! A runtime's poll cannot grant itself access. Park the old attempt first,
//! then attach the same actor to a new attempt after all decisions settle.
use super::*;

pub(super) async fn held(tx: &mut Tx<'_>, work: Uuid) -> Result<Option<Attempt>, sqlx::Error> {
    let attempt = sqlx::query_as("SELECT a.id,(a.data#>>'{agent_run,request_run_id}')::uuid AS call_id,a.lease_token AS lease,true AS sent,false AS resume,false AS active,false AS live,a.data->'native_external' AS held
 FROM public.work w JOIN public.work_attempts a ON a.work_id=w.id AND a.attempt_number=w.attempt_count
 WHERE w.id=$1 AND w.status='DISPATCH' AND w.paused AND NOT w.cancel_requested AND w.deleted_at IS NULL AND w.lease_token IS NULL
 AND w.lease_owner=$2 AND a.worker_id=$2 AND a.status='WAITING_APPROVAL' AND a.finished_at IS NOT NULL AND a.data ? 'native_external'
 AND a.data#>>'{agent_checkpoint,status}'='waiting_for_authorization' AND w.data->'authorization_requests'=a.data->'native_runtime_wait'
 FOR NO KEY UPDATE OF w,a SKIP LOCKED").bind(work).bind(WORKER).fetch_optional(&mut **tx).await?;
    restore(tx, work, attempt).await
}

pub(super) async fn park(
    tx: &mut Tx<'_>,
    work: Uuid,
    current: &Attempt,
    request: &Value,
) -> Result<bool, LaunchError> {
    let Ok(mut ids) = serde_json::from_value::<Vec<Uuid>>(request.clone()) else {
        return Ok(false);
    };
    if ids.is_empty() || ids.len() > 50 {
        return Ok(false);
    }
    ids.sort();
    ids.dedup();
    // A lost /resume reply leaves the observer uncertain. An old waiting
    // snapshot must never open another attempt for the same decisions.
    let matches=sqlx::query_scalar::<_,i64>("SELECT count(*) FROM public.service_action_authorizations r
 JOIN public.runtime_run_grants g ON g.id=r.runtime_grant_id AND g.active
 WHERE g.attempt_key=$1 AND g.agent_id=$2 AND r.id=ANY($3) AND r.agent_id=g.agent_id AND r.context_key=g.context_key
 AND NOT EXISTS(SELECT FROM public.work_attempts prev WHERE prev.work_id=$4
    AND prev.status='WAITING_APPROVAL' AND prev.data->'native_runtime_grant'=to_jsonb(g.id)
    AND prev.data->'native_runtime_wait' ? r.id::text)
 AND r.source='runtime' AND r.status IN ('pending','approved','denied','expired','invalidated')")
 .bind(current.id).bind(current.held.context.agent).bind(&ids).bind(work).fetch_one(&mut **tx).await?;
    if matches != ids.len() as i64 {
        return Ok(false);
    }
    let ids = json!(ids);
    sqlx::query("UPDATE public.work_attempts SET status='WAITING_APPROVAL',finished_at=clock_timestamp(),
 data=jsonb_set(data,'{agent_checkpoint,status}',to_jsonb('waiting_for_authorization'::text))||jsonb_build_object('native_runtime_wait',$2::jsonb) WHERE id=$1")
 .bind(current.id).bind(&ids).execute(&mut **tx).await?;
    let changed=sqlx::query("UPDATE public.work SET status='DISPATCH',paused=true,lease_token=NULL,lease_expires_at=NULL,next_attempt_at=NULL,
 data=data||jsonb_build_object('pause_reasons',jsonb_build_array('approval'::text),'authorization_requests',$2::jsonb),
 execution_result=jsonb_build_object('disposition','waiting_for_authorization','authorization_requests',$2::jsonb),
 updated_at=clock_timestamp(),revision=revision+1 WHERE id=$1 AND lease_token=$3 AND lease_expires_at>clock_timestamp()")
 .bind(work).bind(&ids).bind(current.lease).execute(&mut **tx).await?;
    if changed.rows_affected() != 1 {
        return Err(LaunchError::Conflict);
    }
    if current.held.managed() {
        managed::park(tx, current.call_id)
            .await
            .map_err(execution::store_error)?;
    }
    crate::core::websocket::notify(tx, "task.update", None, json!({"id":work})).await?;
    Ok(true)
}

pub(super) async fn continuation(
    tx: &mut Tx<'_>,
    attempt: Uuid,
) -> Result<Option<Value>, sqlx::Error> {
    // A resumed observer may ask the parked actor to continue once. On an
    // ambiguous network failure its successor can only observe that actor.
    sqlx::query_scalar(
        "UPDATE public.work_attempts SET data=data-'native_resume_pending'
 WHERE id=$1 AND data ? 'native_resume_pending' RETURNING data->'native_runtime_decisions'",
    )
    .bind(attempt)
    .fetch_optional(&mut **tx)
    .await
}

pub(in crate::app::work::native_text) async fn wake(
    pool: &PgPool,
    key: &Encryption,
) -> Result<(), LaunchError> {
    super::children::wake(pool, key).await?;
    let ids=sqlx::query_scalar::<_,Uuid>("SELECT w.id FROM public.work w JOIN public.work_attempts a ON a.work_id=w.id AND a.attempt_number=w.attempt_count
 WHERE w.status='DISPATCH' AND w.paused AND w.lease_owner=$1 AND w.data->'pause_reasons'='[\"approval\"]'::jsonb
 AND a.status='WAITING_APPROVAL' AND a.data ? 'native_runtime_wait'
 AND NOT w.cancel_requested AND w.deleted_at IS NULL
 AND (w.next_attempt_at IS NULL OR w.next_attempt_at<=clock_timestamp()
      OR NOT EXISTS(SELECT FROM public.service_action_authorizations r WHERE r.status='pending' AND a.data->'native_runtime_wait' ? r.id::text))
 ORDER BY w.next_attempt_at NULLS FIRST,w.updated_at,w.id LIMIT 32").bind(WORKER).fetch_all(pool).await?;
    for work in ids {
        let mut tx = pool.begin().await?;
        let Some(old) = held(&mut tx, work).await? else {
            continue;
        };
        let (number, mut data) = sqlx::query_as::<_, (i32, Value)>(
            "SELECT attempt_number,data FROM public.work_attempts WHERE id=$1",
        )
        .bind(old.id)
        .fetch_one(&mut *tx)
        .await?;
        let grant: Uuid = serde_json::from_value(data["native_runtime_grant"].clone())
            .map_err(|_| LaunchError::InvalidInput)?;
        let agent = old.held.context.agent;
        let Some(token) = old.held.target.principal else {
            continue;
        };
        if old.held.prompt.is_empty()
            || !runtime_grants::review_grant(&mut tx, key, agent, token, grant).await?
        {
            if old.held.managed() {
                managed::finish(&mut tx, old.call_id, None)
                    .await
                    .map_err(execution::store_error)?;
            }
            crate::app::services::revoke_contexts_in(&mut tx, agent, &[format!("work:{work}")])
                .await?;
            sqlx::query("UPDATE public.work SET status='ERROR',paused=false,lease_owner=NULL,next_attempt_at=NULL,execution_result=NULL,data=data-ARRAY['pause_reasons','authorization_requests','_agent_run_identity'],last_error='Remote authority expired.',revision=revision+1 WHERE id=$1").bind(work).execute(&mut *tx).await?;
        } else {
            if sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM public.service_action_authorizations WHERE status='pending' AND $1::jsonb ? id::text)").bind(&data["native_runtime_wait"]).fetch_one(&mut *tx).await? {
                sqlx::query("UPDATE public.work SET next_attempt_at=clock_timestamp()+interval '60 seconds' WHERE id=$1").bind(work).execute(&mut *tx).await?;
                tx.commit().await?;
                continue;
            }
            match check_capacity(&mut tx, work, agent, old.held.context.owner, Some(1)).await {
                Err(LaunchError::Conflict) => {
                    sqlx::query("UPDATE public.work SET next_attempt_at=clock_timestamp()+interval '2 seconds' WHERE id=$1").bind(work).execute(&mut *tx).await?;
                    tx.commit().await?;
                    continue;
                }
                other => other?,
            }
            let attempt = Uuid::new_v4();
            let lease = Uuid::new_v4();
            data["agent_run"]["attempt_id"] = json!(attempt);
            data["agent_checkpoint"]["status"] = json!("interrupted");
            data["native_runtime_decisions"] = data["native_runtime_wait"].take();
            data.as_object_mut()
                .ok_or(LaunchError::InvalidInput)?
                .remove("native_runtime_wait");
            data["native_resume_pending"] = json!(true);
            sqlx::query("INSERT INTO public.work_attempts(id,work_id,attempt_number,phase,status,worker_id,lease_token,data) VALUES($1,$2,$3,'DISPATCH','CLAIMED',$4,$5,$6)")
 .bind(attempt).bind(work).bind(number+1).bind(WORKER).bind(lease).bind(&data).execute(&mut *tx).await?;
            let moved=sqlx::query("UPDATE public.runtime_run_grants SET attempt_key=$2 WHERE id=$1 AND attempt_key=$3 AND active").bind(grant).bind(attempt).bind(old.id).execute(&mut *tx).await?;
            if moved.rows_affected() != 1 {
                return Err(LaunchError::Conflict);
            }
            sqlx::query("UPDATE public.work SET status='EXEC',attempt_count=attempt_count+1,paused=false,next_attempt_at=NULL,lease_token=$2,lease_expires_at=clock_timestamp()+make_interval(secs=>$4::integer),execution_result=NULL,
 data=(data-ARRAY['pause_reasons','authorization_requests'])||jsonb_build_object('_agent_run_identity',$3::jsonb),updated_at=clock_timestamp(),revision=revision+1 WHERE id=$1")
 .bind(work).bind(lease).bind(&data["agent_run"]).bind(LEASE_SECONDS).execute(&mut *tx).await?;
        }
        sqlx::query("UPDATE public.work_attempts SET data=data #- '{agent_checkpoint,data,run_context}' WHERE id=$1").bind(old.id).execute(&mut *tx).await?;
        crate::core::websocket::notify(&mut tx, "task.update", None, json!({"id":work})).await?;
        tx.commit().await?;
    }
    Ok(())
}
