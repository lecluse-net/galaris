//! An answered Process or Goal question can open exactly one further attempt.
//! Bind the answer to the frozen request and carry over its run budget.
use super::*;

pub(crate) async fn resume(
    pool: &PgPool,
    tx: &mut Tx<'_>,
    key: &Encryption,
    work: Uuid,
    agent: i32,
    user: i32,
    question: &Value,
) -> Result<(), LaunchError> {
    let id = question["id"]
        .as_str()
        .and_then(|s| Uuid::parse_str(s).ok())
        .ok_or(LaunchError::Forbidden)?;
    let input =
        json!({"question_id":id,"question":question["question"],"response":question["response"]})
            .to_string();
    let (previous,cost,claim,inference,frozen,paused,decision,attempt):(Uuid,f64,Value,Uuid,Value,bool,Option<Uuid>,i32)=sqlx::query_as(
 "SELECT p.id,w.cost,p.data#>'{native_text,claim}',i.id,i.request,w.paused,CASE WHEN w.goal_id IS NOT NULL THEN (w.dispatch_result#>>'{decision_inference,inference_id}')::uuid END,w.attempt_count FROM public.work w
 JOIN public.work_attempts p ON p.work_id=w.id AND p.attempt_number=w.attempt_count AND p.status='SUCCESS' AND p.data ? 'native_input'
 JOIN public.llm_inferences i ON to_jsonb(i.id)=p.data#>'{native_text,inference_id}' AND i.status='paused'
 AND i.authority#>'{origin_claim,claim}'=p.data#>'{native_text,claim}' AND i.authority#>'{origin_claim,lease_token}'=to_jsonb(p.lease_token)
 WHERE w.id=$1 AND w.status='DISPATCH' AND (w.goal_id IS NULL OR w.attempt_count=2) AND w.agent_id=$2 AND w.requester_user_id=$3
 AND w.lease_owner=$4 AND p.worker_id=$4 AND w.lease_token IS NULL AND NOT w.cancel_requested AND w.deleted_at IS NULL
 AND ((w.goal_id IS NULL AND w.data->'native_process_activity'='true' AND p.data#>>'{native_tools,effects,-1,tool_name}'='process_activity_question')
   OR (w.goal_id IS NOT NULL AND p.data#>>'{native_tools,effects,-1,tool_name}'='goal_ask_referrer'
       AND w.dispatch_result#>>'{decision_inference,inference_id}' IS NOT NULL AND EXISTS(
          SELECT FROM public.work c JOIN public.messenger_interactions i ON i.metadata->'await_work_id'=to_jsonb(c.id)
           WHERE c.parent_id=w.id AND c.source_work_id=w.id AND c.goal_id=w.goal_id AND c.status='SUCCESS'
           AND i.id=$5 AND i.kind='goal_referrer_question' AND i.status='RESOLVED')))
 AND w.data#>>'{input_request,status}'='delivered'
 AND w.data#>'{input_request,key}'=to_jsonb($5::uuid) AND p.data->'native_input'=to_jsonb($5::uuid)
 AND p.data->'native_input_result'=w.execution_result AND w.data->>'input_context'=$6 AND p.finished_at IS NOT NULL
 AND p.data#>'{agent_run,request_run_id}'=w.data#>'{input_request,request_run_id}'
 FOR NO KEY UPDATE OF w FOR SHARE OF p,i")
 .bind(work).bind(agent).bind(user).bind(WORKER).bind(id).bind(&input).fetch_optional(&mut **tx).await?.ok_or(LaunchError::Forbidden)?;
    if paused {
        return Err(LaunchError::Conflict);
    }
    let target =
        catalog::resolve_execution(tx, agent, user, Effort::Standard, None, Some(key)).await?;
    if target.driver != WorkDriver::Internal {
        return Err(LaunchError::Unsupported);
    }
    check_capacity(tx, work, agent, user, target.parallel_work_items).await?;
    let old: WorkClaim = serde_json::from_value(claim).map_err(|_| LaunchError::Forbidden)?;
    let frozen = crate::app::inference::store::hydrate_input(inference, frozen)
        .await.map_err(|_| InferenceError::Storage)?;
    let mut stored: InferenceRequest =
        serde_json::from_value(frozen).map_err(|_| LaunchError::Forbidden)?;
    let language = ["en", "fr", "zh"]
        .into_iter()
        .find(|lang| {
            stored.system_prompt.ends_with(&format!(
                "Work language: {lang}"
            ))
        })
        .ok_or(LaunchError::Forbidden)?;
    let (mut run, mut request) =
        text_turn(&target, work, agent, cost, stored.prompt.clone(), language);
    if old.work_id != work
        || old.attempt_id != previous
        || old.agent_id != agent
        || !old.permits(&stored)
        || old.model_id != run.claim.model_id
        || old.model_code != run.claim.model_code
        || !old.request_limit.is_some_and(|n| (1..=500).contains(&n))
    {
        return Err(LaunchError::Forbidden);
    }
    run.claim.run_id = old.run_id;
    run.claim.request_limit = old.request_limit;
    request.run_id = old.run_id;
    stored.origin = run.claim.origin();
    // Keep the original driver when admitting the answer.
    // A dispatched Goal freezes its deadline during dispatch. A forced
    // Process activity takes its deadline directly from the SDK policy.
    let mut expected = request.clone();
    if old.driver == WorkDriver::ClaudeEmbedded {
        let initial = catalog::resolve_target(
            tx,
            agent,
            user,
            Effort::Standard,
            None,
            Some(key),
            old.driver,
        )
        .await?;
        if initial.model_id != old.model_id {
            return Err(LaunchError::Forbidden);
        }
        run.claim.driver = old.driver;
        request.parameters.temperature = None;
        expected.parameters.temperature = None;
        if decision.is_none() {
            expected.deadline_seconds = initial.deadline_seconds;
            request.deadline_seconds = initial.deadline_seconds;
        }
    }
    if json!(stored) != json!(expected) {
        return Err(LaunchError::Forbidden);
    }
    request.prompt.push_str(if decision.is_some() {
        "\nGoal referrer reply (text-only continuation):\n"
    } else {
        "\nProcess activity reply:\n"
    });
    request.prompt.push_str(&input);
    let lease = Uuid::new_v4();
    sqlx::query("UPDATE public.work SET execution_result=NULL,data=jsonb_set(data,'{input_request,consumed}','true') WHERE id=$1")
 .bind(work).execute(&mut **tx).await?;
    persist_execution(
        tx,
        &run,
        lease,
        user,
        ExecutionStart::Retry {
            number: attempt.checked_add(1).ok_or(LaunchError::Conflict)?,
            previous,
            effort: Effort::Standard,
            text_only: decision.is_some(),
            decision,
        },
    )
    .await?;
    execution::reserve_operation(
        &InferenceStore::new(pool.clone()),
        tx,
        run.inference_id,
        &request,
        &run.claim,
        lease,
    )
    .await?;
    Ok(())
}

/// One parked execution and one authorized continuation share the same run.
/// The Work must retain the charges incurred before the human answered.
#[cfg(test)]
pub(crate) async fn assert_answered_run(
    pool: &PgPool,
    work: Uuid,
    execution_calls: i64,
    answered_attempts: i64,
) -> Result<(), sqlx::Error> {
    let (calls, attempts, runs, models, budget, cost, billed): (i64, i64, i64, i64, i64, f64, f64) =
        sqlx::query_as(
            "SELECT count(*), count(DISTINCT a.id), count(DISTINCT c.agent_run_id),
                    count(DISTINCT c.llm_id), count(DISTINCT a.data#>'{native_text,claim,request_limit}'),
                    w.cost::float8, (SELECT sum(cost)::float8 FROM llm_calls WHERE work_id=w.id)
             FROM work w JOIN work_attempts a ON a.work_id=w.id
             JOIN llm_calls c ON c.work_id=w.id AND c.work_attempt_id=a.id
             WHERE w.id=$1 AND w.status='SUCCESS' AND w.lease_token IS NULL
               AND c.purpose='agent.exec' AND c.status='completed'
               AND to_jsonb(c.agent_run_id)=a.data#>'{native_text,claim,run_id}'
             GROUP BY w.id",
        )
        .bind(work)
        .fetch_one(pool)
        .await?;
    assert_eq!(
        (calls, attempts, runs, models, budget),
        (execution_calls, answered_attempts, 1, 1, 1)
    );
    assert!(
        billed > 0.0 && (cost - billed).abs() < 1e-8,
        "Work {cost}, calls {billed}"
    );
    Ok(())
}
