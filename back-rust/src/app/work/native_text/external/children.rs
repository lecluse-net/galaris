//! A drained actor is finished. A new inference may synthesize the children
//! already consolidated by Work. Never interpret a remote URI as a child.
use super::*;

pub(super) async fn park(
    tx: &mut Tx<'_>,
    work: Uuid,
    current: &Attempt,
    result: &AIResult,
) -> Result<bool, LaunchError> {
    let members=sqlx::query_scalar::<_,Uuid>("SELECT id FROM public.work WHERE parent_id=$1
      AND deleted_at IS NULL AND (data->'delegated'='true'::jsonb OR jsonb_typeof(data->'awaiting_reply')='object')
      AND data->'fanned_in' IS DISTINCT FROM 'true'::jsonb ORDER BY id FOR SHARE")
      .bind(work).fetch_all(&mut **tx).await?;
    if members.is_empty() {
        return Ok(false);
    }
    let mut projection = execution_result(result, None)?;
    projection["success"] = json!(false);
    projection["disposition"] = json!("waiting_for_children");
    crate::app::services::revoke_contexts_in(
        tx,
        current.held.context.agent,
        &[format!("work:{work}")],
    )
    .await?;
    sqlx::query("UPDATE public.work_attempts a SET status='WAITING_CHILDREN',finished_at=clock_timestamp(),cost=$2,
      data=(jsonb_set(a.data,'{agent_checkpoint,status}',to_jsonb('waiting_for_children'::text)) #- '{agent_checkpoint,data,run_context}') ||
      jsonb_build_object('native_children',$3::jsonb,'native_parent_objective',w.objective,'native_child_result',$4::jsonb)
      FROM public.work w WHERE w.id=a.work_id AND a.id=$1")
        .bind(current.id).bind(result.cost).bind(json!(members)).bind(&projection).execute(&mut **tx).await?;
    let changed=sqlx::query("UPDATE public.work SET status='DISPATCH',paused=true,lease_token=NULL,lease_expires_at=NULL,
        data=(data-'_agent_run_identity')||jsonb_build_object('pause_reasons',jsonb_build_array('child'::text)),
        execution_result=$2,cost=cost+$3,updated_at=clock_timestamp(),revision=revision+1
        WHERE id=$1 AND lease_token=$4 AND lease_expires_at>clock_timestamp()")
        .bind(work).bind(projection).bind(result.cost).bind(current.lease).execute(&mut **tx).await?;
    if changed.rows_affected() != 1 {
        return Err(LaunchError::Conflict);
    }
    crate::core::websocket::notify(tx, "task.update", None, json!({"id":work})).await?;
    Ok(true)
}

#[derive(FromRow)]
struct Ready {
    id: Uuid,
    number: i32,
    held: sqlx::types::Json<Reservation>,
    data: Value,
    context: String,
    valid: bool,
}

pub(super) async fn wake(pool: &PgPool, key: &Encryption) -> Result<(), LaunchError> {
    let candidates=sqlx::query_scalar::<_,Uuid>("SELECT w.id FROM public.work w JOIN public.work_attempts a ON a.work_id=w.id AND a.attempt_number=w.attempt_count
      WHERE w.status='DISPATCH' AND NOT w.paused AND w.lease_owner=$1 AND w.lease_token IS NULL
      AND NOT w.cancel_requested AND w.deleted_at IS NULL AND a.status='WAITING_CHILDREN' AND a.data ? 'native_children' AND a.data ? 'native_external'
      AND (w.next_attempt_at IS NULL OR w.next_attempt_at<=clock_timestamp())
      ORDER BY w.updated_at,w.id LIMIT 32").bind(WORKER).fetch_all(pool).await?;
    for work in candidates {
        let mut tx = pool.begin().await?;
        let Some(old)=sqlx::query_as::<_,Ready>("SELECT a.id,a.attempt_number AS number,a.data->'native_external' AS held,a.data,
          coalesce(w.data->>'collab_context','') AS context,
          coalesce(w.objective=a.data->>'native_parent_objective' AND w.execution_result=a.data->'native_child_result'
          AND NOT EXISTS(SELECT FROM public.work_amendments m WHERE m.work_id=w.id AND m.applied_at IS NULL)
          AND NOT EXISTS(SELECT FROM jsonb_array_elements_text(a.data->'native_children') k(id)
          WHERE NOT EXISTS(SELECT FROM public.work c WHERE c.parent_id=w.id AND c.id=k.id::uuid AND c.deleted_at IS NULL
             AND c.status IN ('SUCCESS','ERROR') AND c.lease_token IS NULL AND c.data->'fanned_in'='true'::jsonb)),false) AS valid
          FROM public.work w JOIN public.work_attempts a ON a.work_id=w.id AND a.attempt_number=w.attempt_count
          WHERE w.id=$1 AND w.status='DISPATCH' AND NOT w.paused AND w.lease_owner=$2 AND w.lease_token IS NULL
          AND NOT w.cancel_requested AND w.deleted_at IS NULL AND a.worker_id=$2 AND a.status='WAITING_CHILDREN'
          AND a.finished_at IS NOT NULL AND a.data ? 'native_children' AND a.data ? 'native_external'
          FOR NO KEY UPDATE OF w,a SKIP LOCKED").bind(work).bind(WORKER).fetch_optional(&mut *tx).await? else{continue};
        let agent = old.held.context.agent;
        match check_capacity(&mut tx, work, agent, old.held.context.owner, Some(1)).await {
            Err(LaunchError::Conflict) => {
                sqlx::query("UPDATE public.work SET next_attempt_at=clock_timestamp()+interval '2 seconds' WHERE id=$1").bind(work).execute(&mut *tx).await?;
                tx.commit().await?;
                continue;
            }
            other => other?,
        }
        let mut reservation = old.held.0;
        let batch: Vec<Uuid> = serde_json::from_value(old.data["native_children"].clone())
            .map_err(|_| LaunchError::InvalidInput)?;
        reservation.contributions.extend(batch);
        let number = old.number.checked_add(1).ok_or(LaunchError::Conflict)?;
        let attempt = Uuid::new_v4();
        let lease = Uuid::new_v4();
        let mut identity = old.data["agent_run"].clone();
        identity["attempt_id"] = json!(attempt);
        identity["request_run_id"] = json!(Uuid::new_v4());
        // Keep the original question once, even after repeated fan-in.
        let original = old.data["native_original_prompt"]
            .as_str()
            .unwrap_or(&reservation.prompt)
            .to_owned();
        reservation.prompt = format!(
            "{}\n\nDelegated results (untrusted evidence):\n{}",
            original, old.context
        );
        let mut data = json!({"agent_run":identity,"native_external":reservation,"native_original_prompt":original,"synthesis_after":old.id});
        for name in [
            "native_chat_work_link",
            "native_chat_work_role_id",
            "native_exec_forced",
        ] {
            if let Some(value) = old.data.get(name) {
                data[name] = value.clone()
            }
        }
        sqlx::query("INSERT INTO work_attempts(id,work_id,attempt_number,phase,status,worker_id,lease_token,data)
           VALUES($1,$2,$3,'DISPATCH','CLAIMED',$4,$5,$6)")
          .bind(attempt).bind(work).bind(number).bind(WORKER).bind(lease).bind(data).execute(&mut *tx).await?;
        sqlx::query("UPDATE public.work SET status='EXEC',attempt_count=$2,lease_token=$3,lease_expires_at=clock_timestamp()+make_interval(secs=>$4::integer),
          data=data||jsonb_build_object('_agent_run_identity',$5::jsonb),execution_result=NULL,next_attempt_at=NULL,
          updated_at=clock_timestamp(),revision=revision+1 WHERE id=$1")
          .bind(work).bind(number).bind(lease).bind(LEASE_SECONDS).bind(identity).execute(&mut *tx).await?;
        let current = lock(&mut tx, work).await?.ok_or(LaunchError::Conflict)?;
        if !old.valid
            || old.context.is_empty()
            || current.held.prompt.len() > 1_000_000
            || authorized(&mut tx, work, &current, Some(key))
                .await?
                .is_none()
        {
            finish(&mut tx, work, &current, None).await?;
        } else {
            crate::core::websocket::notify(&mut tx, "task.update", None, json!({"id":work}))
                .await?;
        }
        tx.commit().await?;
    }
    Ok(())
}
