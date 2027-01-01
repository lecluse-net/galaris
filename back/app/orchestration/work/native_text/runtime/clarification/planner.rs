//! A planner may ask once. Keep the successful PLAN attempt and its exact
//! question, then reserve a new PLAN attempt after an answer or timeout.
use super::*;
use crate::app::messenger::clarification::Pending;

pub(in crate::app::orchestration::work) async fn ask(
    tx: &mut Tx<'_>,
    work: Uuid,
    attempt: Uuid,
    lease: Uuid,
    output: &Value,
    cost: f64,
) -> Result<(), InferenceError> {
    let (room,anchor,agent,requester,role,language,label):(Uuid,Uuid,i32,i32,Value,String,String)=sqlx::query_as(
        "SELECT r.room_id,w.messenger_message_id,w.agent_id,w.requester_user_id,
            a.data->'native_chat_work_role_id',w.data->>'language',w.label
         FROM public.work w JOIN public.work_attempts a ON w.id=a.work_id
         JOIN public.conversation_work_links l ON l.work_id=w.id AND a.data->'native_chat_work_link'=to_jsonb(l.id)
         JOIN public.conversation_rounds r ON r.id=l.round_id
         WHERE w.id=$1 AND a.id=$2 AND a.lease_token=$3 AND w.lease_token=$3 AND w.status='PLAN'
           AND a.phase='PLAN' AND a.attempt_number=2 AND w.attempt_count=2 AND a.status='CLAIMED'
           AND w.lease_owner=$4 AND w.lease_expires_at>clock_timestamp() AND w.plan IS NULL
           AND NOT w.paused AND NOT w.cancel_requested AND w.deleted_at IS NULL
           AND NOT (w.data ?| ARRAY['clarifications','native_clarification','clarification_questions'])")
       .bind(work).bind(attempt).bind(lease).bind(NATIVE_OWNER)
       .fetch_optional(&mut **tx).await.map_err(storage)?.ok_or(InferenceError::Forbidden)?;
    let role = serde_json::from_value(role).map_err(|_| InferenceError::Forbidden)?;
    if !crate::core::authorize::lock_any(tx, requester, role, &["CHAT_SEND"])
        .await
        .map_err(storage)?
        || !lock_human_dialogue_for_role(tx, agent, requester, role)
            .await
            .map_err(storage)?
        || native_input::lock_target(tx, room, requester)
            .await?
            .is_none_or(|t| t.agent_id != agent)
    {
        return Err(InferenceError::Forbidden);
    }
    let questions = questions_for(output, &[], &language);
    let id = crate::app::messenger::questions::publish(
        tx,
        crate::app::messenger::questions::Prompt::Clarification(Question {
            room,
            anchor,
            agent,
            work,
            attempt,
            requester,
            number: 1,
            language: &language,
            title: &label,
            questions: &questions,
        }),
    )
    .await?;
    let changed = sqlx::query(
        "UPDATE public.work w SET paused=true,lease_token=NULL,lease_expires_at=NULL,
        next_attempt_at=NULL,cost=w.cost+$4,revision=revision+1,updated_at=clock_timestamp(),
        data=(w.data-'_agent_run_identity')||jsonb_build_object('native_clarification',i.id,
            'clarification_interaction_id',i.id,'clarification_questions',$5::jsonb,
            'pause_reasons',jsonb_build_array('clarify'),'clarification_deadline',i.expires_at)
        FROM public.messenger_interactions i WHERE w.id=$1 AND i.id=$2 AND w.lease_token=$3
        AND w.lease_expires_at>clock_timestamp()",
    )
    .bind(work)
    .bind(id)
    .bind(lease)
    .bind(cost)
    .bind(json!(questions))
    .execute(&mut **tx)
    .await
    .map_err(storage)?;
    if changed.rows_affected() != 1 {
        return Err(InferenceError::Forbidden);
    }
    let closed=sqlx::query("UPDATE public.work_attempts SET status='SUCCESS',cost=$2,retryable=false,
        finished_at=clock_timestamp(),data=data||jsonb_build_object('native_planner_question',$3::uuid)
        WHERE id=$1 AND status='CLAIMED' AND finished_at IS NULL")
        .bind(attempt).bind(cost).bind(id).execute(&mut **tx).await.map_err(storage)?;
    if closed.rows_affected() != 1 {
        return Err(InferenceError::Forbidden);
    }
    crate::core::websocket::notify(tx, "task.update", None, json!({"id":work}))
        .await
        .map_err(storage)
}

#[derive(FromRow)]
struct Wait {
    forced_plan: bool,
    agent: i32,
    requester: i32,
    owner: i32,
    role: Value,
    scope: Value,
    questions: Value,
    link: Uuid,
}

pub(super) async fn resume(
    tx: &mut Tx<'_>,
    store: &InferenceStore,
    pending: &Pending,
    response: Option<(&Target, Uuid, &str)>,
    encryption: Option<&Encryption>,
) -> Result<(), LaunchError> {
    let wait=sqlx::query_as::<_,Wait>(
        "SELECT w.agent_id AS agent,w.requester_user_id AS requester,g.user_id AS owner,
                a.data->'native_plan_forced' IS NOT DISTINCT FROM 'true'::jsonb AS forced_plan,
                a.data->'native_chat_work_role_id' AS role,w.data->'execution_scope' AS scope,
                w.data->'clarification_questions' AS questions,l.id AS link
         FROM public.work w JOIN public.work_attempts a ON a.work_id=w.id
         JOIN public.agents g ON g.id=w.agent_id AND g.deleted_at IS NULL
         JOIN public.conversation_work_links l ON l.work_id=w.id AND a.data->'native_chat_work_link'=to_jsonb(l.id)
         JOIN public.messenger_interactions i ON a.data->'native_planner_question'=to_jsonb(i.id)
         WHERE w.id=$1 AND a.id=$2 AND i.id=$3 AND w.lease_owner=$4 AND a.worker_id=$4
           AND w.status='PLAN' AND w.paused AND NOT w.cancel_requested AND w.deleted_at IS NULL
           AND w.lease_token IS NULL AND w.plan IS NULL AND w.execution_result IS NULL
           AND w.data->'pause_reasons'='[\"clarify\"]'::jsonb AND w.data->'native_clarification'=to_jsonb(i.id)
           AND w.attempt_count=2 AND a.attempt_number=2 AND a.phase='PLAN' AND a.status='SUCCESS'
           AND a.finished_at IS NOT NULL AND i.metadata->'native_dispatch_attempt'=to_jsonb(a.id)
           AND a.data#>ARRAY['agent_inference_receipts',a.data#>>'{agent_run,planning_inference_id}','status']='\"completed\"'::jsonb
         FOR NO KEY UPDATE OF w NOWAIT")
       .bind(pending.work).bind(pending.attempt).bind(pending.id).bind(NATIVE_OWNER)
       .fetch_optional(&mut **tx).await?.ok_or(LaunchError::Conflict)?;
    let role = serde_json::from_value(wait.role).map_err(|_| LaunchError::Forbidden)?;
    if !valid_chat_work_source_in(tx, pending.work, pending.attempt).await?
        || !crate::core::authorize::lock_any(tx, wait.requester, role, &["CHAT_SEND"]).await?
        || !lock_human_dialogue_for_role(tx, wait.agent, wait.requester, role).await?
    {
        return Err(LaunchError::Forbidden);
    }
    let target = catalog::resolve(tx, wait.agent, wait.requester, None, encryption).await?;
    if target.driver != WorkDriver::Internal {
        return Err(LaunchError::Unsupported);
    }
    check_capacity(
        tx,
        pending.work,
        wait.agent,
        wait.owner,
        target.parallel_work_items,
    )
    .await?;
    let mut scope = wait.scope;
    let mut turn = json!({"questions":wait.questions,"interaction_id":pending.id,"answer":null});
    if let Some((caller, message, text)) = response {
        if caller.agent_id != wait.agent
            || caller.requester != wait.requester
            || !clarification::resolve(tx, pending.id, message).await?
        {
            return Err(LaunchError::Forbidden);
        }
        amend(&mut scope, pending.work, 1, text.trim())?;
        turn["answer"] = json!(text.trim());
        turn["message_id"] = json!(message);
    } else {
        let expired=sqlx::query("UPDATE public.messenger_interactions SET status='EXPIRED',resolved_at=COALESCE(resolved_at,clock_timestamp())
            WHERE id=$1 AND expires_at<=clock_timestamp() AND status IN ('PENDING','EXPIRED')")
            .bind(pending.id).execute(&mut **tx).await?;
        if expired.rows_affected() != 1 {
            return Err(LaunchError::Conflict);
        }
    }
    let lease = PlanningLease {
        work_id: pending.work,
        attempt_id: Uuid::new_v4(),
        lease_token: Uuid::new_v4(),
    };
    sqlx::query("UPDATE public.work SET paused=false,next_attempt_at=NULL,attempt_count=3,lease_token=$2,
        lease_expires_at=clock_timestamp()+make_interval(secs=>$3::integer),
        data=(data-ARRAY['pause_reasons','clarification_questions','clarification_deadline',
            'clarification_interaction_id','native_clarification'])||jsonb_build_object('execution_scope',$4::jsonb,
            'clarifications',jsonb_build_array($5::jsonb),'native_planner_resume',$6::uuid)
        WHERE id=$1")
        .bind(pending.work).bind(lease.lease_token).bind(LEASE_SECONDS).bind(scope).bind(turn).bind(pending.attempt)
        .execute(&mut **tx).await?;
    let mut metadata = json!({"native_plan_workflow":true,"native_chat_work_link":wait.link,
        "native_chat_work_role_id":role,"native_planner_resume":pending.attempt});
    if wait.forced_plan {
        metadata["native_plan_forced"] = json!(true);
    }
    sqlx::query("INSERT INTO public.work_attempts(id,work_id,attempt_number,phase,status,worker_id,lease_token,data)
        VALUES($1,$2,3,'PLAN','CLAIMED',$3,$4,$5)")
        .bind(lease.attempt_id).bind(pending.work).bind(NATIVE_OWNER).bind(lease.lease_token).bind(metadata)
        .execute(&mut **tx).await?;
    reserve_planning_in(store, tx, lease, encryption)
        .await
        .map_err(|e| LaunchError::Inference(e.inference_error()))?;
    Ok(())
}

pub(super) async fn expire(
    pool: &PgPool,
    store: &InferenceStore,
    encryption: Option<&Encryption>,
) -> Result<(), InferenceError> {
    #[derive(FromRow)]
    struct Expired {
        #[sqlx(flatten)]
        pending: Pending,
        label: String,
        language: String,
    }
    for _ in 0..32 {
        let mut tx = pool.begin().await.map_err(storage)?;
        // Keep the Work and question locked across a failed reservation. A
        // rollback must undo the tentative lease, scope, attempt and journal.
        let Some(Expired { pending,label,language })=sqlx::query_as::<_,Expired>(
            r#"SELECT i.id,w.id AS work,a.id AS attempt,w.attempt_count AS number,true AS planner,
                      w.label,COALESCE(w.data->>'language','en') AS language
               FROM public.messenger_interactions i JOIN public.work w
                 ON w.id=CASE WHEN pg_input_is_valid(i.metadata->>'work_id','uuid') THEN (i.metadata->>'work_id')::uuid END
               JOIN public.work_attempts a ON a.work_id=w.id AND a.data->'native_planner_question'=to_jsonb(i.id)
               WHERE w.lease_owner=$1 AND a.worker_id=$1
                 AND w.status='PLAN' AND w.paused AND NOT w.cancel_requested AND w.deleted_at IS NULL
                 AND w.lease_token IS NULL AND w.plan IS NULL AND w.execution_result IS NULL
                 AND (w.next_attempt_at IS NULL OR w.next_attempt_at<=clock_timestamp())
                 AND w.data->'pause_reasons'='["clarify"]'::jsonb AND w.data->'native_clarification'=to_jsonb(i.id)
                 AND w.attempt_count=2 AND a.attempt_number=2 AND a.phase='PLAN' AND a.status='SUCCESS'
                 AND a.finished_at IS NOT NULL AND i.metadata->'native_dispatch_attempt'=to_jsonb(a.id)
                 AND i.metadata->'work_id'=to_jsonb(w.id) AND i.kind='planner_clarification'
                 AND i.status IN ('PENDING','EXPIRED') AND i.expires_at<=clock_timestamp()
               ORDER BY COALESCE(w.next_attempt_at,i.expires_at),i.id LIMIT 1
               FOR NO KEY UPDATE OF w,i SKIP LOCKED"#)
            .bind(NATIVE_OWNER)
            .fetch_optional(&mut *tx).await.map_err(storage)? else {
                tx.rollback().await.map_err(storage)?;
                break;
            };
        let mut reservation = tx.begin().await.map_err(storage)?;
        match resume(&mut reservation, store, &pending, None, encryption).await {
            Ok(()) => reservation.commit().await.map_err(storage)?,
            Err(error) => {
                reservation.rollback().await.map_err(storage)?;
                if matches!(
                    error,
                    LaunchError::Conflict
                        | LaunchError::Storage(_)
                        | LaunchError::Inference(InferenceError::Storage)
                ) {
                    // Yield to later questions if capacity or storage is busy.
                    sqlx::query("UPDATE public.work SET next_attempt_at=clock_timestamp()+interval '5 seconds' WHERE id=$1")
                        .bind(pending.work).execute(&mut *tx).await.map_err(storage)?;
                    if !matches!(error, LaunchError::Conflict) {
                        tracing::warn!(work_id=%pending.work,"Planner reservation will retry after a storage error");
                    }
                } else {
                    unavailable(&mut tx, &pending, &label, &language, &error).await?;
                }
            }
        }
        tx.commit().await.map_err(storage)?;
    }
    Ok(())
}

/// The PLAN attempt which asked a question succeeded and its receipt must
/// remain immutable, even when the next PLAN is no longer authorized.
async fn unavailable(
    tx: &mut Tx<'_>,
    pending: &Pending,
    label: &str,
    language: &str,
    error: &LaunchError,
) -> Result<(), InferenceError> {
    let message = if let Some(setting) = error.missing_model() {
        setting.message(language)
    } else {
        match language {
            "fr" => "Travail arrêté. Le planificateur n’est plus disponible après expiration de la question.",
            "zh" => "澄清问题已过期，规划器不再可用，工作已停止。",
            _ => "Work stopped because the planner was unavailable when the question expired.",
        }
    };
    let result = crate::app::orchestration::work::native_plan::workflow::failure(
        label,
        message,
        0.0,
        json!({"stage":"planner_resume","interaction_id":pending.id}),
    );
    sqlx::query(
        "UPDATE public.messenger_interactions SET status='EXPIRED',
        resolved_at=COALESCE(resolved_at,clock_timestamp()) WHERE id=$1",
    )
    .bind(pending.id)
    .execute(&mut **tx)
    .await
    .map_err(storage)?;
    sqlx::query("UPDATE public.work SET paused=false,status='ERROR',next_attempt_at=NULL,
        feedback=$2,last_error=$2,execution_result=$3,revision=revision+1,updated_at=clock_timestamp(),
        data=(data-ARRAY['pause_reasons','clarification_questions','clarification_deadline',
            'clarification_interaction_id','native_clarification'])
            ||jsonb_build_object('native_planner_resume_failure',$4::uuid,
                'clarifications',jsonb_build_array(jsonb_build_object(
                    'questions',data->'clarification_questions','interaction_id',$5::uuid,'answer',null)))
        WHERE id=$1")
        .bind(pending.work).bind(message).bind(result).bind(pending.attempt).bind(pending.id)
        .execute(&mut **tx).await.map_err(storage)?;
    crate::core::websocket::notify(tx, "task.update", None, json!({"id":pending.work}))
        .await
        .map_err(storage)
}
