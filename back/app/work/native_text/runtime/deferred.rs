//! A settled dispatch can wait for capacity without holding a phase lease.

use super::*;

const WAITING: &str = "Work is waiting for capacity to start its next phase.";

pub(super) async fn park(
    tx: &mut Tx<'_>,
    work: &OwnedWork,
    dispatch: &Value,
    attempt_cost: f64,
    total_cost: f64,
) -> Result<(), InferenceError> {
    let updated = sqlx::query(
        "UPDATE public.work SET status='DISPATCH',dispatch_result=$3,cost=$4,
           lease_token=NULL,lease_expires_at=NULL,next_attempt_at=clock_timestamp()+interval '5 seconds',
           last_error=$5,data=(data-'_agent_run_identity') || jsonb_build_object('native_dispatch_wait',$6::uuid),
           updated_at=clock_timestamp(),revision=revision+CASE WHEN $7 THEN 0 ELSE 1 END
        WHERE id=$1 AND NOT paused AND NOT cancel_requested AND deleted_at IS NULL
          AND to_jsonb(attempt_count)=COALESCE(data->'native_dispatch_number','1'::jsonb)
          AND lease_owner=$8
          AND ((status='CREATE' AND lease_token=$2 AND lease_expires_at>clock_timestamp()) OR
              (status='DISPATCH' AND lease_token IS NULL AND data->'native_dispatch_wait'=to_jsonb($6::uuid)))",
    ).bind(work.work_id).bind(work.lease_token).bind(dispatch).bind(total_cost)
        .bind(WAITING).bind(work.attempt_id).bind(work.deferred).bind(NATIVE_OWNER)
        .execute(&mut **tx).await.map_err(storage)?;
    if updated.rows_affected() != 1 {
        return Err(InferenceError::Forbidden);
    }
    if !work.deferred {
        close_attempt(tx, work, "SUCCESS", attempt_cost, None).await?;
    }
    Ok(())
}

pub(super) async fn reserve(
    tx: &mut Tx<'_>,
    work: &OwnedWork,
    dispatch: Option<&Value>,
    frozen: &NativeDispatch,
    encryption: Option<&Encryption>,
) -> Result<Option<catalog::Target>, LaunchError> {
    let requester = work.requester_user_id.ok_or(LaunchError::Forbidden)?;
    let (owner, reasoning_override): (i32, Option<String>) = sqlx::query_as(
        "SELECT a.user_id,w.reasoning_effort_override FROM public.work w
         JOIN public.agents a ON a.id=w.agent_id AND a.deleted_at IS NULL
         JOIN public.users u ON u.id=$2 AND u.is_active
         WHERE w.id=$1 FOR SHARE OF a,u",
    )
    .bind(work.work_id)
    .bind(requester)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(LaunchError::Forbidden)?;
    let effort = if dispatch.is_some_and(|d| d["decision"]["effort"] == "high") {
        Effort::High
    } else {
        Effort::Standard
    };
    let execute = dispatch.is_some_and(|d| d["decision"]["route"] == "EXEC");
    let target = catalog::resolve_target(
        tx,
        work.agent_id,
        requester,
        effort,
        reasoning_override.as_deref(),
        encryption,
        WorkDriver::for_execution(execute),
    )
    .await?;
    // The standard direct successor uses the originally frozen inference. Do
    // not use a model or execution policy that changed while dispatch waited.
    if effort == Effort::Standard && execute {
        let claim = &frozen.executor_claim;
        let language = match frozen.language {
            Language::En => "en",
            Language::Fr => "fr",
            Language::Zh => "zh",
        };
        let expected_prompt = format!(
            "{}\nRespond in the work language ({language}) unless asked otherwise.",
            target.system_prompt
        );
        if claim.model_id != target.model_id
            || claim.model_code != target.model_code
            || claim.reasoning_effort != target.reasoning_effort
            || claim.request_limit != Some(target.request_limit)
            || claim.executor_profile_effort.as_deref()
                != Some(effort_code(target.executor_profile_effort))
            || frozen.executor.system_prompt != expected_prompt
            || frozen.executor.deadline_seconds != target.deadline_seconds
        {
            return Err(LaunchError::Unsupported);
        }
    }
    if work.deferred || execute {
        check_capacity(tx, work.work_id, work.agent_id, owner, target.parallel_work_items).await?;
    } else {
        // The current phase still owns its concurrency slot.
        native_budget::admit(tx, work.work_id).await?;
    }
    Ok((execute && effort == Effort::High).then_some(target))
}

pub(super) async fn deny(
    tx: &mut Tx<'_>,
    work: &OwnedWork,
    dispatch: Option<&Value>,
    result: &AIResult,
    attempt_cost: f64,
    total_cost: f64,
) -> Result<(), InferenceError> {
    let message = "The next Work phase can no longer be admitted.";
    let mut failure = result.clone();
    failure.success = false;
    failure.result.clear();
    failure.structured_output = None;
    failure.metadata.insert("stage".into(), json!("dispatch"));
    failure.metadata.insert(
        "dispatch_inference_id".into(),
        json!(work.run()?.inference_id),
    );
    fail_dispatch(
        tx,
        work,
        attempt_cost,
        total_cost,
        dispatch,
        &execution_result(&failure, Some(message))?,
        message,
        !work.deferred,
    )
    .await
}

pub(super) async fn reconcile(
    pool: &PgPool,
    store: &InferenceStore,
    encryption: Option<&Encryption>,
) -> Result<(), InferenceError> {
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM public.work WHERE status='DISPATCH' AND lease_owner=$1
          AND lease_token IS NULL AND NOT paused AND NOT cancel_requested AND deleted_at IS NULL
          AND next_attempt_at<=clock_timestamp() AND data ? 'native_dispatch_wait'
         ORDER BY next_attempt_at,id LIMIT 20",
    )
    .bind(NATIVE_OWNER)
    .fetch_all(pool)
    .await
    .map_err(storage)?;
    for id in ids {
        if let Err(error) = process(pool, store, encryption, id).await {
            tracing::warn!(work_id=%id,%error,"Could not release a deferred Work phase");
        }
    }
    Ok(())
}

async fn process(
    pool: &PgPool,
    store: &InferenceStore,
    encryption: Option<&Encryption>,
    id: Uuid,
) -> Result<(), InferenceError> {
    let mut tx = pool.begin().await.map_err(storage)?;
    let work: Option<OwnedWork> = sqlx::query_as(
        "SELECT t.id AS work_id,a.id AS attempt_id,t.agent_id,t.requester_user_id,a.lease_token,t.status::text,
            NULL::timestamptz AS lease_until,false AS expired,false AS paused,false AS cancelled,
            false AS deleted,false AS planned_leaf,COALESCE(a.data ? 'native_chat_work_link',false) AS chat_work,
            CASE WHEN pg_input_is_valid(a.data->>'native_chat_work_link','uuid')
                 THEN (a.data->>'native_chat_work_link')::uuid END AS chat_link,
            a.data->'native_chat_work_role_id' AS chat_role,NULL::boolean AS model_fallback_used,
            NULL::jsonb AS work_plan,
            NULL::integer AS pause_requested_by,NULL::uuid AS waiting_for_tool,
            NULL::jsonb AS tool_receipts,NULL::jsonb AS tool_context,false AS has_mutations,
            false AS resumed_execution,
            false AS synthesis,
            t.last_error AS error,a.data->'native_text' AS native_run,false AS matching_binding,
            a.data#>ARRAY[$3::text,a.data#>>'{native_text,inference_id}'] AS acknowledged,true AS deferred
         FROM public.work t JOIN public.work_attempts a ON a.work_id=t.id AND a.attempt_number=t.attempt_count
         WHERE t.id=$1 AND t.lease_owner=$2 AND t.status='DISPATCH'
           AND to_jsonb(t.attempt_count)=COALESCE(t.data->'native_dispatch_number','1'::jsonb)
           AND t.data->'native_dispatch_wait'=to_jsonb(a.id) AND t.lease_token IS NULL AND t.lease_expires_at IS NULL
           AND NOT t.paused AND NOT t.cancel_requested AND t.deleted_at IS NULL
           AND t.next_attempt_at<=clock_timestamp() AND t.execution_result IS NULL AND t.dispatch_result IS NOT NULL
           AND a.worker_id=$2 AND a.phase='CREATE' AND a.status='SUCCESS' AND a.finished_at IS NOT NULL
           AND NOT EXISTS (SELECT FROM public.work_attempts p WHERE p.work_id=t.id AND p.attempt_number>t.attempt_count)
           AND jsonb_typeof(a.data#>'{native_text,dispatch}')='object'
         FOR NO KEY UPDATE OF t SKIP LOCKED",
    ).bind(id).bind(NATIVE_OWNER).bind(execution::RECEIPT_KEY).fetch_optional(&mut *tx).await.map_err(storage)?;
    let Some(work) = work else {
        return Ok(());
    };
    let mut run = work.run()?;
    run.restore_dispatch(&mut tx, id).await?;
    let dispatch = run.dispatch.as_ref().ok_or(InferenceError::Forbidden)?;
    let Some((request, authority, status, result)) = store
        .terminal_in(&mut tx, run.inference_id)
        .await
        .map_err(storage)?
    else {
        return Err(InferenceError::Forbidden);
    };
    let request = serde_json::from_value(request).map_err(storage)?;
    if status != InferenceState::Completed
        || !result.success
        || !run.claim.permits_step(&request, WorkStep::Dispatch)
        || !same_operation(&authority, &run, work.lease_token)
        || authority.requester_user_id != work.requester_user_id
        || work.acknowledged != Some(json!({"run_id":run.claim.run_id,"status":status}))
    {
        return Err(InferenceError::Forbidden);
    }
    settle_dispatch(
        &mut tx, store, &work, &run, dispatch, &result, true, encryption,
    )
    .await?;
    tx.commit().await.map_err(storage)
}
