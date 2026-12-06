use std::{collections::HashMap, sync::Arc, time::Duration};

use chrono::{DateTime, Utc};
use futures_util::StreamExt;
use serde_json::{Value, json};
use sqlx::{Acquire, FromRow, PgPool, Postgres, Transaction};
use tokio::{
    task::JoinSet,
    time::{Instant, MissedTickBehavior},
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    app::{
        agent::{
            contracts::{AIResult, InferenceError, InferenceRequest},
            policy::{DispatchDecision, Effort, Language, Organization, Route},
        },
        harness::claude_execution::ClaudeExecution,
        llm::store::{InferenceAuthority, InferenceState, InferenceStore},
        task::{
            execution,
            inference::{TaskDriver, TaskStep, lock_task_parent_in, validate_task_parent_in},
            native_plan::{
                reserve::{PlanningLease, reserve_planning_in},
                workflow::reconcile_native_plans,
            },
        },
    },
    core::params::crypto::Encryption,
};

use super::{
    ChatLink, LEASE_SECONDS, LaunchError, NATIVE_OWNER, NativeDispatch, NativeRun, catalog,
    effort_code, run_identity, text_turn,
};

const TICK: Duration = Duration::from_secs(1);
const CLOSED_ATTEMPT_SWEEP: Duration = Duration::from_secs(5);
const MAX_ACTIVE_CLAUDE: usize = 8;
const DISPATCH_EXPIRED: &str =
    "The native Task dispatch lease expired before execution was reserved.";
const DISPATCH_CANCELLED: &str =
    "Native Task dispatch ended without reserving execution after cancellation.";

type Tx<'a> = Transaction<'a, Postgres>;

#[derive(FromRow)]
struct OwnedTask {
    task_id: Uuid,
    attempt_id: Uuid,
    agent_id: i32,
    requester_user_id: Option<i32>,
    lease_token: Uuid,
    lease_until: Option<DateTime<Utc>>,
    status: String,
    expired: bool,
    paused: bool,
    cancelled: bool,
    deleted: bool,
    planned_leaf: bool,
    chat_task: bool,
    chat_link: Option<Uuid>,
    chat_role: Option<Value>,
    model_fallback_used: Option<bool>,
    error: Option<String>,
    native_run: Value,
    matching_binding: bool,
    acknowledged: Option<Value>,
}

impl OwnedTask {
    fn retains_owner(&self) -> bool {
        self.planned_leaf || self.chat_task
    }

    fn chat_link(&self) -> Result<Option<ChatLink>, InferenceError> {
        if !self.chat_task {
            return Ok(None);
        }
        let id = self.chat_link.ok_or(InferenceError::Forbidden)?;
        let role = self.chat_role.as_ref().ok_or(InferenceError::Forbidden)?;
        let role_id =
            serde_json::from_value(role.clone()).map_err(|_| InferenceError::Forbidden)?;
        Ok(Some(ChatLink { id, role_id }))
    }

    fn run(&self) -> Result<NativeRun, InferenceError> {
        let run: NativeRun =
            serde_json::from_value(self.native_run.clone()).map_err(|_| InferenceError::Storage)?;
        if run.claim.task_id != self.task_id
            || run.claim.attempt_id != self.attempt_id
            || run.claim.agent_id != self.agent_id
            || !run.base_cost.is_finite()
            || run.base_cost < 0.0
        {
            return Err(InferenceError::Forbidden);
        }
        Ok(run)
    }

    fn stopped(&self, step: TaskStep) -> bool {
        let expected = match step {
            TaskStep::Dispatch => "CREATE",
            TaskStep::Execute => "EXEC",
            TaskStep::Planning | TaskStep::Synthesis => "PLAN",
        };
        self.status != expected || self.paused || self.cancelled || self.deleted
    }
}

struct ManualTurn {
    run: NativeRun,
    lease_token: Uuid,
    request: InferenceRequest,
}

pub(crate) async fn serve(
    pool: PgPool,
    encryption: Option<Arc<Encryption>>,
    shutdown: CancellationToken,
) {
    let executor = encryption
        .clone()
        .map(|key| Arc::new(ClaudeExecution::configured(pool.clone(), key)));
    let store = InferenceStore::new(pool.clone());
    let mut active = JoinSet::new();
    let mut scheduled = HashMap::new();
    let mut clock = tokio::time::interval(TICK);
    let mut next_sweep = Instant::now();
    clock.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            biased;
            _ = shutdown.cancelled() => break,
            joined = active.join_next_with_id(), if !active.is_empty() => {
                match joined {
                    Some(Ok((id, ()))) => { scheduled.remove(&id); }
                    Some(Err(error)) => {
                        scheduled.remove(&error.id());
                        tracing::error!("A Task Claude worker stopped unexpectedly");
                    }
                    None => {}
                }
            }
            _ = clock.tick() => {
                let ready = sqlx::query_scalar::<_, bool>(
                    "SELECT to_regclass('public.tasks') IS NOT NULL
                         AND to_regclass('public.llm_inferences') IS NOT NULL",
                ).fetch_one(&pool).await.unwrap_or(false);
                if !ready {
                    continue;
                }
                if Instant::now() >= next_sweep {
                    if let Err(error) = finish_closed_attempts(&pool, &store).await {
                        tracing::warn!(%error, "Could not stop queued Claude turns of closed Tasks");
                    }
                    next_sweep = Instant::now() + CLOSED_ATTEMPT_SWEEP;
                }
                let candidates = match owned_tasks(&pool).await {
                    Ok(candidates) => candidates,
                    Err(error) => {
                        tracing::warn!(%error, "Could not read the native Task queue");
                        continue;
                    }
                };
                for task_id in candidates {
                    if shutdown.is_cancelled() {
                        break;
                    }
                    let may_start = active.len() < MAX_ACTIVE_CLAUDE
                        && !scheduled.values().any(|id| *id == task_id);
                    match reconcile(&pool, &store, task_id, may_start, encryption.as_deref()).await {
                        Ok(Some(turn)) => {
                            let executor = executor.clone();
                            let pool = pool.clone();
                            let store = store.clone();
                            let shutdown = shutdown.child_token();
                            let job = active.spawn(async move {
                                let id = turn.run.inference_id;
                                if let Err(error) = run_manual(&pool, &store, executor.as_deref(), turn, shutdown).await {
                                    tracing::warn!(inference_id = %id, %error, "Task Claude inference awaits reconciliation");
                                }
                            });
                            scheduled.insert(job.id(), task_id);
                        }
                        Ok(None) => {}
                        Err(error) => tracing::warn!(%task_id, %error, "Could not reconcile a native Task"),
                    }
                }
                if let Err(error) = reconcile_native_plans(&pool, &store, encryption.as_deref()).await {
                    tracing::warn!(?error, "Could not reconcile native Task plans");
                }
            }
        }
    }
    while active.join_next().await.is_some() {}
}

async fn owned_tasks(pool: &PgPool) -> Result<Vec<Uuid>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT t.id FROM public.tasks t
         JOIN public.task_attempts a ON a.task_id=t.id AND a.lease_token=t.lease_token
         WHERE t.lease_owner=$1 AND a.worker_id=$1 AND a.status='CLAIMED'
           AND a.finished_at IS NULL AND a.data ? 'native_text'
         ORDER BY t.lease_expires_at NULLS FIRST,t.id LIMIT 100",
    )
    .bind(NATIVE_OWNER)
    .fetch_all(pool)
    .await
}

async fn reconcile(
    pool: &PgPool,
    store: &InferenceStore,
    task_id: Uuid,
    may_start: bool,
    encryption: Option<&Encryption>,
) -> Result<Option<ManualTurn>, InferenceError> {
    let mut tx = pool.begin().await.map_err(storage)?;
    let Some(task) = lock_owned(&mut tx, task_id).await? else {
        return Ok(None);
    };
    let run = task.run()?;
    let step = run_step(&run);
    let parent_revoked = if task.planned_leaf {
        match validate_task_parent_in(&mut tx, task_id).await {
            Ok(()) => false,
            Err(InferenceError::Forbidden) => true,
            Err(error) => return Err(error),
        }
    } else {
        false
    };
    let stopped = task.stopped(step) || parent_revoked;
    if task.expired || stopped {
        let preserve_call_accounting = run.dispatch.is_some() || task.planned_leaf;
        let mut terminal = if !stopped || preserve_call_accounting {
            recover_expired_result(&mut tx, store, &task, &run, !stopped).await?
        } else {
            None
        };
        if !stopped && let Some(result) = &terminal {
            settle(&mut tx, store, &task, &run, result, false, encryption).await?;
            tx.commit().await.map_err(storage)?;
            return Ok(None);
        }
        if preserve_call_accounting && terminal.is_none() {
            if !stopped {
                terminal = recover_expired_result(&mut tx, store, &task, &run, false).await?;
            }
            if terminal.is_none()
                && matches!(
                    store
                        .read_in(&mut tx, run.inference_id)
                        .await
                        .map_err(storage)?
                        .status,
                    InferenceState::Running | InferenceState::Pausing | InferenceState::Stopping
                )
            {
                // The worker observes the revoked Task and finalizes provider
                // accounting. Keep only the source receipt open until then.
                tx.commit().await.map_err(storage)?;
                return Ok(None);
            }
        }
        if run.claim.driver == TaskDriver::ClaudeEmbedded {
            stop_pending_claude(&mut tx, store, &run, task.lease_token).await?;
        }
        let accounting = terminal
            .as_ref()
            .filter(|_| preserve_call_accounting)
            .map(|result| {
                let projection = run.dispatch.as_ref().and_then(|dispatch| {
                    let reason = if stopped {
                        DISPATCH_CANCELLED
                    } else {
                        DISPATCH_EXPIRED
                    };
                    dispatch_projection(&run, dispatch, result, Some(reason), task.chat_task).0
                });
                let total_cost = run.base_cost + result.cost;
                (projection, result.cost, total_cost)
            })
            .filter(|(_, cost, total)| *cost >= 0.0 && total.is_finite());
        close_revoked(&mut tx, &task, stopped, accounting).await?;
        tx.commit().await.map_err(storage)?;
        return Ok(None);
    }
    renew(&mut tx, &task).await?;
    if let Some(result) =
        execution::record_outcome(store, &mut tx, run.inference_id, task.lease_token).await?
    {
        settle(&mut tx, store, &task, &run, &result, true, encryption).await?;
        tx.commit().await.map_err(storage)?;
        return Ok(None);
    }
    let launch = if may_start && run.claim.driver == TaskDriver::ClaudeEmbedded {
        let snapshot = store
            .read_in(&mut tx, run.inference_id)
            .await
            .map_err(storage)?;
        if snapshot.status == InferenceState::Queued {
            let request = serde_json::from_value(snapshot.request).map_err(storage)?;
            Some(ManualTurn {
                request,
                run,
                lease_token: task.lease_token,
            })
        } else {
            None
        }
    } else {
        None
    };
    tx.commit().await.map_err(storage)?;
    Ok(launch)
}

async fn lock_owned(tx: &mut Tx<'_>, task_id: Uuid) -> Result<Option<OwnedTask>, InferenceError> {
    lock_task_parent_in(tx, task_id).await?;
    sqlx::query_as(
        "SELECT t.id AS task_id,a.id AS attempt_id,t.agent_id,t.requester_user_id,t.lease_token,t.status::text,
                t.lease_expires_at AS lease_until,
                COALESCE(t.lease_expires_at<=clock_timestamp(),true) AS expired,
                t.paused,t.cancel_requested AS cancelled,t.deleted_at IS NOT NULL AS deleted,
                (t.parent_id IS NOT NULL
                 OR COALESCE(a.data ? 'native_plan_parent', false)) AS planned_leaf,
                COALESCE(a.data ? 'native_chat_task_link',false) AS chat_task,
                CASE WHEN pg_input_is_valid(a.data->>'native_chat_task_link','uuid')
                     THEN (a.data->>'native_chat_task_link')::uuid END AS chat_link,
                a.data->'native_chat_task_role_id' AS chat_role,
                CASE WHEN a.data->'native_exec_forced'='true'::jsonb
                           OR (a.phase='DISPATCH' AND a.data ? 'native_chat_task_link')
                     THEN a.data#>>'{agent_run,effort}'='high'
                      AND a.data#>>'{agent_run,executor_profile_effort}'='standard'
                END AS model_fallback_used,
                t.last_error AS error,a.data->'native_text' AS native_run,
                COALESCE(t.data->'_agent_run_identity'=a.data->'agent_run',false) AS matching_binding,
                a.data#>ARRAY[$3::text,a.data#>>'{native_text,inference_id}'] AS acknowledged
         FROM public.tasks t
         JOIN public.task_attempts a ON a.task_id=t.id AND a.lease_token=t.lease_token
         WHERE t.id=$1 AND t.lease_owner=$2 AND a.worker_id=$2 AND a.status='CLAIMED'
           AND a.finished_at IS NULL AND a.data ? 'native_text'
           AND NOT EXISTS (SELECT FROM public.task_attempts newer WHERE newer.task_id=t.id
                            AND newer.attempt_number>a.attempt_number)
         FOR NO KEY UPDATE OF t,a SKIP LOCKED",
    )
    .bind(task_id)
    .bind(NATIVE_OWNER)
    .bind(execution::RECEIPT_KEY)
    .fetch_optional(&mut **tx)
    .await
    .map_err(storage)
}

async fn renew(tx: &mut Tx<'_>, task: &OwnedTask) -> Result<(), InferenceError> {
    sqlx::query(
        "UPDATE public.tasks SET lease_expires_at=clock_timestamp()+make_interval(secs=>$3::integer)
         WHERE id=$1 AND lease_token=$2 AND status=$4::taskstatus AND NOT paused
           AND NOT cancel_requested AND deleted_at IS NULL
           AND lease_expires_at>clock_timestamp()
           AND lease_expires_at<=clock_timestamp()+interval '20 seconds'",
    )
    .bind(task.task_id)
    .bind(task.lease_token)
    .bind(LEASE_SECONDS)
    .bind(&task.status)
    .execute(&mut **tx)
    .await
    .map_err(storage)?;
    Ok(())
}

async fn recover_expired_result(
    tx: &mut Tx<'_>,
    store: &InferenceStore,
    task: &OwnedTask,
    run: &NativeRun,
    accept_receipt: bool,
) -> Result<Option<AIResult>, InferenceError> {
    let Some(lease_until) = task.lease_until.filter(|_| task.matching_binding) else {
        return Ok(None);
    };
    let terminal = if task.acknowledged.is_some() || !accept_receipt {
        store.terminal_in(tx, run.inference_id).await
    } else {
        store
            .terminal_before_in(tx, run.inference_id, lease_until)
            .await
    };
    let Some((request, authority, status, result)) = terminal.map_err(storage)? else {
        return Ok(None);
    };
    let request = serde_json::from_value(request).map_err(storage)?;
    if !run.claim.permits_step(&request, run_step(run))
        || !same_operation(&authority, run, task.lease_token)
        || authority.requester_user_id != task.requester_user_id
    {
        return Ok(None);
    }
    let receipt = json!({"run_id":run.claim.run_id,"status":status});
    if let Some(acknowledged) = &task.acknowledged {
        // The original receipt was validated under an active source lease.
        return Ok((*acknowledged == receipt).then_some(result));
    }
    if !accept_receipt {
        return Ok(Some(result));
    }
    if run.dispatch.is_none() && (status != InferenceState::Completed || !result.success) {
        return Ok(None);
    }
    // The terminal write committed before expiry. Record its receipt under
    // the same source lock as Task completion, without reviving that lease.
    let updated = sqlx::query(
        "UPDATE public.task_attempts SET data=jsonb_set(
            data, ARRAY[$4::text], COALESCE(data->$4,'{}'::jsonb) || jsonb_build_object($5::text,$6::jsonb)
         ) WHERE id=$1 AND lease_token=$2 AND worker_id=$3 AND status='CLAIMED'
           AND (data->$4 IS NULL OR jsonb_typeof(data->$4)='object')",
    )
    .bind(task.attempt_id)
    .bind(task.lease_token)
    .bind(NATIVE_OWNER)
    .bind(execution::RECEIPT_KEY)
    .bind(run.inference_id.to_string())
    .bind(receipt)
    .execute(&mut **tx)
    .await
    .map_err(storage)?;
    Ok((updated.rows_affected() == 1).then_some(result))
}

async fn stop_pending_claude(
    tx: &mut Tx<'_>,
    store: &InferenceStore,
    run: &NativeRun,
    lease_token: Uuid,
) -> Result<(), InferenceError> {
    store
        .stop_manual_source_in(
            tx,
            run.inference_id,
            "task",
            &run.claim.task_id.to_string(),
            &operation_proof(run, lease_token),
        )
        .await
        .map_err(storage)?;
    Ok(())
}

/// Force termination can finalize the Task before this runtime wakes. Its
/// finished attempt still carries the exact immutable native operation proof.
async fn finish_closed_attempts(
    pool: &PgPool,
    store: &InferenceStore,
) -> Result<(), InferenceError> {
    let mut tx = pool.begin().await.map_err(storage)?;
    let queued: Vec<(Uuid, Uuid, sqlx::types::Json<NativeRun>)> = sqlx::query_as(
        "SELECT a.id, a.lease_token, a.data->'native_text'
         FROM public.llm_inferences i
         JOIN public.task_attempts a ON a.id = CASE
             WHEN pg_input_is_valid(i.authority#>>'{origin_claim,claim,attempt_id}','uuid')
             THEN (i.authority#>>'{origin_claim,claim,attempt_id}')::uuid END
         WHERE i.status='queued' AND i.authority @> '{\"manual_driver\":true,\"source_kind\":\"task\"}'::jsonb
           AND a.worker_id=$1 AND a.finished_at IS NOT NULL AND a.status <> 'CLAIMED'
           AND a.data #>> '{native_text,inference_id}' = i.id::text
         ORDER BY i.created_at,i.id LIMIT 20 FOR SHARE OF a SKIP LOCKED",
    )
    .bind(NATIVE_OWNER)
    .fetch_all(&mut *tx)
    .await
    .map_err(storage)?;
    for (attempt_id, lease_token, run) in queued {
        if run.claim.attempt_id == attempt_id && run.claim.driver == TaskDriver::ClaudeEmbedded {
            stop_pending_claude(&mut tx, store, &run.0, lease_token).await?;
        }
    }
    tx.commit().await.map_err(storage)
}

fn operation_proof(run: &NativeRun, lease: Uuid) -> Value {
    let mut proof =
        json!({"inference_id": run.inference_id, "lease_token": lease, "claim": run.claim});
    if run.dispatch.is_some() {
        proof["step"] = json!("dispatch");
    }
    proof
}

fn run_step(run: &NativeRun) -> TaskStep {
    if run.dispatch.is_some() {
        TaskStep::Dispatch
    } else {
        TaskStep::Execute
    }
}

fn same_operation(authority: &InferenceAuthority, run: &NativeRun, lease: Uuid) -> bool {
    authority.manual_driver == (run.claim.driver == TaskDriver::ClaudeEmbedded)
        && authority.source_kind.as_deref() == Some("task")
        && authority.source_id.as_deref() == Some(run.claim.task_id.to_string().as_str())
        && authority.origin_claim == Some(operation_proof(run, lease))
}

async fn run_manual(
    pool: &PgPool,
    store: &InferenceStore,
    executor: Option<&ClaudeExecution>,
    turn: ManualTurn,
    shutdown: CancellationToken,
) -> Result<(), InferenceError> {
    let ManualTurn {
        run,
        lease_token,
        request,
    } = turn;
    if !run.claim.permits(&request) {
        return Err(InferenceError::Forbidden);
    }
    if let Some(executor) = executor {
        let mut events = execution::stream_claude(
            executor,
            pool,
            run.inference_id,
            &run.claim,
            lease_token,
            request,
            shutdown,
        )
        .await?;
        while events.next().await.is_some() {}
    } else if let Some(claim) = store.claim(run.inference_id).await.map_err(storage)? {
        let mut result = AIResult::new(&request);
        result.fail(InferenceError::Unavailable("Claude Agent is unavailable."));
        store
            .finish(&claim.lease, &result, false)
            .await
            .map_err(storage)?;
    }
    Ok(())
}

async fn settle(
    tx: &mut Tx<'_>,
    store: &InferenceStore,
    task: &OwnedTask,
    run: &NativeRun,
    result: &AIResult,
    lease_active: bool,
    encryption: Option<&Encryption>,
) -> Result<(), InferenceError> {
    if let Some(dispatch) = &run.dispatch {
        settle_dispatch(
            tx,
            store,
            task,
            run,
            dispatch,
            result,
            lease_active,
            encryption,
        )
        .await
    } else {
        complete(tx, task, run, result, !lease_active).await
    }
}

async fn settle_dispatch(
    tx: &mut Tx<'_>,
    store: &InferenceStore,
    task: &OwnedTask,
    run: &NativeRun,
    dispatch: &NativeDispatch,
    result: &AIResult,
    lease_active: bool,
    encryption: Option<&Encryption>,
) -> Result<(), InferenceError> {
    let mut attempt_cost = result.cost;
    let mut total_cost = run.base_cost + attempt_cost;
    if !total_cost.is_finite() || result.cost < 0.0 {
        return Err(InferenceError::Storage);
    }
    let (mut dispatch_result, mut error) = dispatch_projection(
        run,
        dispatch,
        result,
        (!lease_active).then_some(DISPATCH_EXPIRED),
        task.chat_task,
    );
    if lease_active
        && native_plan_decision(dispatch, result)
        && let Some(projection) = dispatch_result.as_mut()
        && projection["decision"]["clarification_questions"] == json!([])
    {
        let ledger = store.read_in(tx, run.inference_id).await.map_err(storage)?;
        attempt_cost = ledger.cost;
        total_cost = run.base_cost + attempt_cost;
        if !total_cost.is_finite() || attempt_cost < 0.0 {
            return Err(InferenceError::Storage);
        }
        projection["policy_notes"] = json!([]);
        match handoff_plan(
            tx,
            store,
            task,
            projection,
            attempt_cost,
            total_cost,
            encryption,
        )
        .await
        {
            Ok(()) => return Ok(()),
            Err(InferenceError::Storage) => return Err(InferenceError::Storage),
            Err(reason) => {
                let message = reason.to_string();
                projection["policy_notes"] = json!([message]);
                error = Some(message);
            }
        }
    }
    let high = if error.is_none()
        && dispatch_result
            .as_ref()
            .is_some_and(|projection| projection["decision"]["effort"] == "high")
    {
        let requester = task.requester_user_id.ok_or(InferenceError::Forbidden)?;
        match catalog::resolve_execution(
            tx,
            task.agent_id,
            requester,
            Effort::High,
            None,
            encryption,
        )
        .await
        {
            Ok(target) if target.driver == TaskDriver::Internal => Some(text_turn(
                &target,
                task.task_id,
                task.agent_id,
                total_cost,
                dispatch.executor.prompt.clone(),
                match dispatch.language {
                    Language::En => "en",
                    Language::Fr => "fr",
                    Language::Zh => "zh",
                },
            )),
            Err(LaunchError::Storage(_)) | Err(LaunchError::Inference(InferenceError::Storage)) => {
                return Err(InferenceError::Storage);
            }
            _ => {
                let message = "The configured high-effort Task model is unavailable.".to_owned();
                if let Some(projection) = &mut dispatch_result {
                    projection["policy_notes"] = json!([message]);
                }
                error = Some(message);
                None
            }
        }
    } else {
        None
    };
    if let Some(error) = error {
        let mut failure = result.clone();
        failure.success = false;
        failure.result.clear();
        failure.structured_output = None;
        failure.metadata.insert("stage".into(), json!("dispatch"));
        failure
            .metadata
            .insert("dispatch_inference_id".into(), json!(run.inference_id));
        failure.metadata.insert("error".into(), json!(&error));
        fail_dispatch(
            tx,
            task,
            attempt_cost,
            total_cost,
            dispatch_result.as_ref(),
            &execution_result(&failure, Some(&error))?,
            &error,
            lease_active,
        )
        .await
    } else {
        let dispatch_result = dispatch_result.ok_or(InferenceError::Storage)?;
        handoff_dispatch(
            tx,
            store,
            task,
            dispatch,
            attempt_cost,
            total_cost,
            &dispatch_result,
            high,
        )
        .await
    }
}

fn dispatch_projection(
    run: &NativeRun,
    dispatch: &NativeDispatch,
    result: &AIResult,
    cannot_handoff: Option<&str>,
    chat_task: bool,
) -> (Option<Value>, Option<String>) {
    let resolved = if result.success {
        result.structured_output.clone().and_then(|mut value| {
            value
                .as_object_mut()?
                .insert("language".into(), json!(dispatch.language));
            serde_json::from_value::<DispatchDecision>(value).ok()
        })
    } else {
        None
    };
    let Some(decision) = resolved else {
        let error = if result.success {
            "Native Task dispatch did not return a valid decision.".into()
        } else {
            failure_message(result)
        };
        return (None, Some(error));
    };
    let direct = dispatch.choices.contains(&decision.choice)
        && decision.choice.route == Route::Exec
        && (decision.choice.effort == Effort::Standard || chat_task)
        && decision.organization == Organization::Direct
        && decision.clarification_questions.is_empty()
        && canonical_direct(result, decision.choice.effort);
    let error = if let Some(reason) = cannot_handoff {
        Some(reason.into())
    } else if !direct {
        Some(
            if chat_task {
                "Native Chat Tasks currently require a direct text execution decision."
            } else {
                "Native Task dispatch requires a direct standard execution decision."
            }
            .into(),
        )
    } else {
        None
    };
    let mut allowed_routes: Vec<_> = dispatch
        .choices
        .iter()
        .map(|choice| match choice.route {
            Route::Exec => "EXEC",
            Route::Plan => "PLAN",
            Route::End => "END",
        })
        .collect();
    allowed_routes.sort_unstable();
    allowed_routes.dedup();
    let projection = json!({
        "prompt": result.prompt,
        "system_prompt": result.system_prompt,
        "messages": result.messages,
        "execution_time": result.execution_time,
        "cost": result.cost,
        "tools_used": result.tools_used,
        "success": true,
        "decision": decision,
        "driver_code": run.claim.driver,
        "allowed_routes": allowed_routes,
        "policy_notes": error.iter().collect::<Vec<_>>(),
        "decision_inference": {"inference_id":run.inference_id,"run_id":run.claim.run_id},
    });
    (Some(projection), error)
}

fn canonical_direct(result: &AIResult, effort: Effort) -> bool {
    let Some(value) = &result.structured_output else {
        return false;
    };
    value["route"] == "EXEC"
        && value["effort"] == effort_code(effort)
        && value["organization"] == "direct"
}

fn native_plan_decision(dispatch: &NativeDispatch, result: &AIResult) -> bool {
    result.success
        && dispatch
            .choices
            .iter()
            .any(|choice| choice.route == Route::Plan && choice.effort == Effort::High)
        && result.structured_output.as_ref().is_some_and(|value| {
            value["route"] == "PLAN"
                && value["effort"] == "high"
                && value["organization"] == "direct"
        })
}

async fn handoff_plan(
    tx: &mut Tx<'_>,
    store: &InferenceStore,
    task: &OwnedTask,
    dispatch: &Value,
    attempt_cost: f64,
    total_cost: f64,
    encryption: Option<&Encryption>,
) -> Result<(), InferenceError> {
    let mut savepoint = tx.begin().await.map_err(storage)?;
    let result = reserve_plan_handoff(
        &mut savepoint,
        store,
        task,
        dispatch,
        attempt_cost,
        total_cost,
        encryption,
    )
    .await;
    if result.is_ok() {
        savepoint.commit().await.map_err(storage)?;
    } else {
        savepoint.rollback().await.map_err(storage)?;
    }
    result
}

async fn reserve_plan_handoff(
    tx: &mut Tx<'_>,
    store: &InferenceStore,
    task: &OwnedTask,
    dispatch: &Value,
    attempt_cost: f64,
    total_cost: f64,
    encryption: Option<&Encryption>,
) -> Result<(), InferenceError> {
    let lease = PlanningLease {
        task_id: task.task_id,
        attempt_id: Uuid::new_v4(),
        lease_token: Uuid::new_v4(),
    };
    let updated = sqlx::query(
        "UPDATE public.tasks SET status='PLAN',effort='high',dispatch_result=$3,cost=$4,
             attempt_count=2,lease_token=$5,
             lease_expires_at=clock_timestamp()+make_interval(secs=>$6::integer),
             data=data-'_agent_run_identity',updated_at=clock_timestamp(),revision=revision+1
         WHERE id=$1 AND lease_token=$2 AND lease_owner=$7 AND status='CREATE' AND attempt_count=1
           AND lease_expires_at>clock_timestamp() AND NOT paused AND NOT cancel_requested
           AND deleted_at IS NULL",
    )
    .bind(task.task_id)
    .bind(task.lease_token)
    .bind(dispatch)
    .bind(total_cost)
    .bind(lease.lease_token)
    .bind(LEASE_SECONDS)
    .bind(NATIVE_OWNER)
    .execute(&mut **tx)
    .await
    .map_err(storage)?;
    if updated.rows_affected() != 1 {
        return Err(InferenceError::Forbidden);
    }
    close_attempt(tx, task, "SUCCESS", attempt_cost, None).await?;
    let mut metadata = json!({"native_plan_workflow":true});
    if let Some(link) = task.chat_link()? {
        link.mark_attempt(&mut metadata);
    }
    sqlx::query(
        "INSERT INTO public.task_attempts
           (id,task_id,attempt_number,phase,status,worker_id,lease_token,data)
         VALUES($1,$2,2,'PLAN','CLAIMED',$3,$4,$5)",
    )
    .bind(lease.attempt_id)
    .bind(task.task_id)
    .bind(NATIVE_OWNER)
    .bind(lease.lease_token)
    .bind(metadata)
    .execute(&mut **tx)
    .await
    .map_err(storage)?;
    reserve_planning_in(store, tx, lease, encryption)
        .await
        .map_err(|error| error.inference_error())?;
    Ok(())
}

async fn fail_dispatch(
    tx: &mut Tx<'_>,
    task: &OwnedTask,
    attempt_cost: f64,
    total_cost: f64,
    dispatch: Option<&Value>,
    output: &Value,
    error: &str,
    lease_active: bool,
) -> Result<(), InferenceError> {
    let updated = sqlx::query(
        "UPDATE public.tasks SET status='ERROR',dispatch_result=$3,cost=$4,execution_result=$8,
             last_error=$5,feedback=$5,lease_token=NULL,lease_expires_at=NULL,
             lease_owner=CASE WHEN $9 THEN lease_owner END,
             cancel_requested=false,next_attempt_at=NULL,consecutive_failures=0,
             data=data-'_agent_run_identity',updated_at=clock_timestamp(),revision=revision+1
         WHERE id=$1 AND lease_token=$2 AND lease_owner=$6 AND status='CREATE' AND attempt_count=1
           AND (NOT $7::boolean OR lease_expires_at>clock_timestamp()) AND NOT paused
           AND NOT cancel_requested AND deleted_at IS NULL",
    )
    .bind(task.task_id)
    .bind(task.lease_token)
    .bind(dispatch)
    .bind(total_cost)
    .bind(error)
    .bind(NATIVE_OWNER)
    .bind(lease_active)
    .bind(output)
    .bind(task.retains_owner())
    .execute(&mut **tx)
    .await
    .map_err(storage)?;
    if updated.rows_affected() != 1 {
        return Err(InferenceError::Forbidden);
    }
    close_attempt(tx, task, "ERROR", attempt_cost, Some(error)).await
}

async fn handoff_dispatch(
    tx: &mut Tx<'_>,
    store: &InferenceStore,
    task: &OwnedTask,
    dispatch: &NativeDispatch,
    attempt_cost: f64,
    total_cost: f64,
    projected: &Value,
    high: Option<(NativeRun, InferenceRequest)>,
) -> Result<(), InferenceError> {
    let (effort, next, request) = match high {
        Some((next, request)) => (Effort::High, next, request),
        None => (
            Effort::Standard,
            NativeRun {
                inference_id: dispatch.executor_id,
                claim: dispatch.executor_claim.clone(),
                base_cost: total_cost,
                dispatch: None,
            },
            dispatch.executor.clone(),
        ),
    };
    let claim = &next.claim;
    let chat_link = task.chat_link()?;
    if claim.task_id != task.task_id
        || claim.agent_id != task.agent_id
        || claim.attempt_id == task.attempt_id
        || claim.driver != TaskDriver::Internal
        || !claim.permits_step(&request, TaskStep::Execute)
        || projected["decision"]["effort"] != effort_code(effort)
    {
        return Err(InferenceError::Forbidden);
    }
    let updated = sqlx::query(
        "UPDATE public.tasks SET status='DISPATCH',effort=$6,dispatch_result=$3,cost=$4
         WHERE id=$1 AND lease_token=$2 AND lease_owner=$5 AND status='CREATE' AND attempt_count=1
           AND lease_expires_at>clock_timestamp() AND NOT paused AND NOT cancel_requested
           AND deleted_at IS NULL",
    )
    .bind(task.task_id)
    .bind(task.lease_token)
    .bind(projected)
    .bind(total_cost)
    .bind(NATIVE_OWNER)
    .bind(effort_code(effort))
    .execute(&mut **tx)
    .await
    .map_err(storage)?;
    if updated.rows_affected() != 1 {
        return Err(InferenceError::Forbidden);
    }
    close_attempt(tx, task, "SUCCESS", attempt_cost, None).await?;

    let lease = Uuid::new_v4();
    let mut identity = run_identity(claim, TaskStep::Execute);
    if chat_link.is_some() {
        identity["execution_inference_id"] = json!(next.inference_id);
        identity["effort"] = json!(effort);
    }
    let mut metadata = json!({"agent_run":identity,"base_cost":total_cost,"native_text":next});
    if let Some(link) = chat_link {
        link.mark_attempt(&mut metadata);
    }
    sqlx::query(
        "INSERT INTO public.task_attempts
         (id,task_id,attempt_number,phase,status,worker_id,lease_token,data)
         VALUES($1,$2,2,'DISPATCH','CLAIMED',$3,$4,$5)",
    )
    .bind(claim.attempt_id)
    .bind(task.task_id)
    .bind(NATIVE_OWNER)
    .bind(lease)
    .bind(metadata)
    .execute(&mut **tx)
    .await
    .map_err(storage)?;
    let updated = sqlx::query(
        "UPDATE public.tasks SET status='EXEC',attempt_count=2,lease_token=$3,
             lease_expires_at=clock_timestamp()+make_interval(secs=>$4::integer),
             data=data || jsonb_build_object('_agent_run_identity',$5::jsonb),
             updated_at=clock_timestamp(),revision=revision+1
         WHERE id=$1 AND lease_token=$2 AND status='DISPATCH' AND lease_owner=$6
           AND lease_expires_at>clock_timestamp()",
    )
    .bind(task.task_id)
    .bind(task.lease_token)
    .bind(lease)
    .bind(LEASE_SECONDS)
    .bind(identity)
    .bind(NATIVE_OWNER)
    .execute(&mut **tx)
    .await
    .map_err(storage)?;
    if updated.rows_affected() != 1 {
        return Err(InferenceError::Forbidden);
    }
    execution::submit_in(store, tx, next.inference_id, &request, claim, lease).await?;
    Ok(())
}

async fn complete(
    tx: &mut Tx<'_>,
    task: &OwnedTask,
    run: &NativeRun,
    result: &AIResult,
    acknowledged_before_expiry: bool,
) -> Result<(), InferenceError> {
    let total_cost = run.base_cost + result.cost;
    if !total_cost.is_finite() || result.cost < 0.0 {
        return Err(InferenceError::Storage);
    }
    let error = (!result.success).then(|| failure_message(result));
    let feedback = error.as_deref().or_else(|| {
        let response = result.result.trim();
        (!response.is_empty()).then_some(response)
    });
    let status = if result.success { "SUCCESS" } else { "ERROR" };
    let mut projection = execution_result(result, error.as_deref())?;
    if let Some(fallback) = task.model_fallback_used {
        let metadata = &mut projection["metadata"];
        metadata["model_id"] = json!(run.claim.model_id);
        metadata["model_code"] = json!(run.claim.model_code);
        metadata["model_fallback_used"] = json!(fallback);
    }
    let updated = sqlx::query(
        "UPDATE public.tasks SET status=$3::taskstatus,execution_result=$4,cost=$5,feedback=$6,
             last_error=$7,lease_token=NULL,lease_expires_at=NULL,
             lease_owner=CASE WHEN $10 THEN lease_owner END,
             cancel_requested=false,next_attempt_at=NULL,consecutive_failures=0,
             data=data-'_agent_run_identity',updated_at=clock_timestamp(),revision=revision+1
         WHERE id=$1 AND lease_token=$2 AND lease_owner=$8 AND status='EXEC'
           AND ($9::boolean OR lease_expires_at>clock_timestamp()) AND NOT paused AND NOT cancel_requested
           AND deleted_at IS NULL",
    )
    .bind(task.task_id)
    .bind(task.lease_token)
    .bind(status)
    .bind(projection)
    .bind(total_cost)
    .bind(feedback)
    .bind(error.as_deref())
    .bind(NATIVE_OWNER)
    .bind(acknowledged_before_expiry)
    .bind(task.retains_owner())
    .execute(&mut **tx)
    .await
    .map_err(storage)?;
    if updated.rows_affected() != 1 {
        return Err(InferenceError::Forbidden);
    }
    close_attempt(tx, task, status, result.cost, error.as_deref()).await
}

async fn close_revoked(
    tx: &mut Tx<'_>,
    task: &OwnedTask,
    stopped: bool,
    dispatch: Option<(Option<Value>, f64, f64)>,
) -> Result<(), InferenceError> {
    // User cancellation may have already written the authoritative Task outcome.
    // Preserve it while closing the exact native attempt and releasing capacity.
    let error = if stopped {
        task.error
            .as_deref()
            .unwrap_or("Native Task execution was cancelled.")
    } else {
        "Native Task execution lease expired."
    };
    let terminal = matches!(task.status.as_str(), "SUCCESS" | "ERROR");
    let next_status = if terminal || task.deleted {
        task.status.as_str()
    } else {
        "ERROR"
    };
    let updated = sqlx::query(
        "UPDATE public.tasks SET status=$3::taskstatus,
             last_error=CASE WHEN status NOT IN ('SUCCESS','ERROR') AND $3='ERROR' THEN COALESCE(last_error,$4) ELSE last_error END,
             feedback=CASE WHEN status NOT IN ('SUCCESS','ERROR') AND $3='ERROR' THEN COALESCE(feedback,$4) ELSE feedback END,
             dispatch_result=COALESCE(dispatch_result,$6),
             cost=COALESCE($7,cost),
             lease_token=NULL,lease_expires_at=NULL,cancel_requested=false,
             lease_owner=CASE WHEN $8 THEN lease_owner END,
             data=data-'_agent_run_identity',updated_at=clock_timestamp(),revision=revision+1
         WHERE id=$1 AND lease_token=$2 AND lease_owner=$5",
    )
    .bind(task.task_id)
    .bind(task.lease_token)
    .bind(next_status)
    .bind(error)
    .bind(NATIVE_OWNER)
    .bind(dispatch.as_ref().and_then(|(result, _, _)| result.as_ref()))
    .bind(dispatch.as_ref().map(|(_, _, cost)| *cost))
    .bind(task.retains_owner())
    .execute(&mut **tx)
    .await
    .map_err(storage)?;
    if updated.rows_affected() != 1 {
        return Err(InferenceError::Forbidden);
    }
    close_attempt(
        tx,
        task,
        if stopped { "CANCELLED" } else { "ERROR" },
        dispatch.as_ref().map_or(0.0, |(_, cost, _)| *cost),
        Some(error),
    )
    .await
}

async fn close_attempt(
    tx: &mut Tx<'_>,
    task: &OwnedTask,
    status: &str,
    cost: f64,
    error: Option<&str>,
) -> Result<(), InferenceError> {
    let updated = sqlx::query(
        "UPDATE public.task_attempts SET status=$4,finished_at=clock_timestamp(),
             cost=$5,error=$6,retryable=false
         WHERE task_id=$1 AND id=$2 AND lease_token=$3 AND worker_id=$7
           AND status='CLAIMED' AND finished_at IS NULL",
    )
    .bind(task.task_id)
    .bind(task.attempt_id)
    .bind(task.lease_token)
    .bind(status)
    .bind(cost)
    .bind(error)
    .bind(NATIVE_OWNER)
    .execute(&mut **tx)
    .await
    .map_err(storage)?;
    if updated.rows_affected() != 1 {
        return Err(InferenceError::Forbidden);
    }
    Ok(())
}

pub(in crate::app::task) fn execution_result(
    result: &AIResult,
    error: Option<&str>,
) -> Result<Value, InferenceError> {
    let failure = error.map(|message| {
        let code = if result
            .metadata
            .get("deadline_exceeded")
            .and_then(Value::as_bool)
            == Some(true)
        {
            "timeout"
        } else if result
            .metadata
            .get("inference_status")
            .and_then(Value::as_str)
            == Some("stopped")
        {
            "cancelled"
        } else {
            "runtime"
        };
        json!({"code":code,"message":message,"retry":"never","effects":"none"})
    });
    let mut payload = serde_json::to_value(result).map_err(storage)?;
    payload["schema_version"] = json!("galaris.execution-result/v2");
    payload["failure"] = json!(failure);
    payload["disposition"] = json!("completed");
    payload["authorization_requests"] = json!([]);
    Ok(payload)
}

pub(in crate::app::task) fn failure_message(result: &AIResult) -> String {
    result
        .metadata
        .get("error")
        .and_then(Value::as_str)
        .unwrap_or("Native Task execution failed.")
        .chars()
        .take(4000)
        .collect()
}

fn storage(_error: impl std::fmt::Display) -> InferenceError {
    InferenceError::Storage
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        app::{
            agent::{
                contracts::{AIMessage, ModelParameters, Output},
                policy::{
                    DispatchSelection, DriverPolicy, Language, TaskConstraints, task_dispatch,
                },
            },
            task::{
                inference::TaskClaim,
                native_text::{persist_dispatch_attempt, seed_legacy_claim},
            },
        },
        core::{database, settings::Settings},
    };

    fn dispatch_fixture(agent_id: i32) -> (NativeRun, InferenceRequest) {
        let DispatchSelection::Infer(choices) = task_dispatch(
            DriverPolicy::for_driver(Some("internal")).unwrap(),
            TaskConstraints {
                current_message: "Inspect this synthetic draft.",
                language: "fr",
                ..Default::default()
            },
        )
        .unwrap() else {
            panic!("automatic Task must offer more than one dispatch choice");
        };
        let claim = TaskClaim {
            task_id: Uuid::new_v4(),
            attempt_id: Uuid::new_v4(),
            run_id: Uuid::new_v4(),
            agent_id,
            model_id: 41,
            model_code: "synthetic-executor".into(),
            reasoning_effort: None,
            executor_profile_effort: Some("standard".into()),
            request_limit: Some(5),
            driver: TaskDriver::Internal,
        };
        let executor = InferenceRequest {
            run_id: claim.run_id,
            llm_id: claim.model_id,
            origin: claim.origin(),
            prompt: "Inspect this synthetic draft.".into(),
            system_prompt: "Reply in French.".into(),
            history: Vec::new(),
            parameters: ModelParameters::default(),
            output: Output::Text,
            purpose: "agent.exec".into(),
            deadline_seconds: None,
        };
        let current = TaskClaim {
            run_id: Uuid::new_v4(),
            attempt_id: Uuid::new_v4(),
            model_id: 42,
            model_code: "synthetic-dispatcher".into(),
            request_limit: Some(3),
            ..claim.clone()
        };
        let request = InferenceRequest {
            run_id: current.run_id,
            llm_id: current.model_id,
            origin: current.origin(),
            prompt: "Route the synthetic draft.".into(),
            system_prompt: String::new(),
            history: Vec::new(),
            parameters: ModelParameters {
                temperature: Some(0.0),
                max_output_tokens: Some(256),
                ..Default::default()
            },
            output: choices.output().unwrap(),
            purpose: "agent.dispatch".into(),
            deadline_seconds: None,
        };
        let run = NativeRun {
            inference_id: Uuid::new_v4(),
            claim: current,
            base_cost: 0.25,
            dispatch: Some(NativeDispatch {
                choices: choices.choices().to_vec(),
                executor,
                executor_claim: claim,
                executor_id: Uuid::new_v4(),
                language: Language::Fr,
            }),
        };
        (run, request)
    }

    #[test]
    fn task_dispatch_handoff_only_accepts_a_live_direct_standard_decision() {
        let (run, request) = dispatch_fixture(17);
        let mut result = AIResult::new(&request);
        result.cost = 0.125;
        let dispatch = run.dispatch.as_ref().unwrap();
        for (route, effort, organization, questions, allowed) in [
            ("EXEC", "standard", "direct", json!([]), true),
            ("PLAN", "high", "direct", json!([]), false),
            ("EXEC", "high", "direct", json!([]), false),
            ("EXEC", "standard", "tracked", json!([]), false),
            ("EXEC", "standard", "clarify", json!(["What scope?"]), false),
            ("EXEC", "standard", "direct", json!(["What scope?"]), false),
        ] {
            result.structured_output = Some(json!({
                "route":route, "effort":effort, "organization":organization,
                "language":"en", "clarification_questions":questions,
            }));
            let (projection, error) = dispatch_projection(&run, dispatch, &result, None, false);
            assert_eq!(error.is_none(), allowed, "{route}/{effort}/{organization}");
            let projection = projection.expect("valid decision");
            assert_eq!(projection["decision"]["language"], "fr");
            assert_eq!(projection["cost"], 0.125);
            assert_eq!(
                projection["decision_inference"]["inference_id"],
                json!(run.inference_id)
            );
        }
        result.structured_output =
            Some(json!({"route":"EXEC","effort":"standard","organization":"direct"}));
        assert_eq!(
            dispatch_projection(&run, dispatch, &result, Some(DISPATCH_EXPIRED), false)
                .1
                .as_deref(),
            Some(DISPATCH_EXPIRED)
        );
        result.fail(InferenceError::Provider(
            "Synthetic decision provider failed.",
        ));
        let (projection, error) = dispatch_projection(&run, dispatch, &result, None, false);
        assert!(projection.is_none());
        assert_eq!(
            error.as_deref(),
            Some("Synthetic decision provider failed.")
        );
    }

    #[tokio::test]
    #[ignore = "requires the synchronized disposable Rust integration database"]
    async fn postgres_task_native_recovers_durable_results_and_preserves_cancellation()
    -> Result<(), Box<dyn std::error::Error>> {
        let settings = Settings::from_env()?;
        assert_eq!(settings.app_env, "test");
        assert_eq!(settings.database.name, "rust_test");
        let pool = database::pool(&settings.database);
        let store = InferenceStore::new(pool.clone());
        let mut tx = pool.begin().await?;
        let key = Uuid::new_v4();
        let user: i32 = sqlx::query_scalar(
            "INSERT INTO public.users (email,hashed_password,is_active)
             VALUES ($1,'synthetic',true) RETURNING id",
        )
        .bind(format!("native-task-runtime-{key}@example.invalid"))
        .fetch_one(&mut *tx)
        .await?;
        let title: i32 = sqlx::query_scalar(
            "INSERT INTO public.titles (label,gender) VALUES ('Synthetic','F') RETURNING id",
        )
        .fetch_one(&mut *tx)
        .await?;
        let agent: i32 = sqlx::query_scalar(
            "INSERT INTO public.agents (code,user_id,title_id,first_name,last_name)
             VALUES ($1,$2,$3,'Synthetic','Agent') RETURNING id",
        )
        .bind(format!("task-rt-{key}"))
        .bind(user)
        .bind(title)
        .fetch_one(&mut *tx)
        .await?;
        let (completed, completed_lease, request) = seed_turn(&mut tx, &store, user, agent).await?;
        let (cancelled, _, _) = seed_turn(&mut tx, &store, user, agent).await?;
        let (unacknowledged, _, unacknowledged_request) =
            seed_turn(&mut tx, &store, user, agent).await?;
        let (late, _, late_request) = seed_turn(&mut tx, &store, user, agent).await?;
        let (detached, _, _) = seed_turn(&mut tx, &store, user, agent).await?;
        let (dispatched, dispatch_request) = seed_dispatch(&mut tx, &store, user, agent).await?;
        tx.commit().await?;

        let mut result = AIResult::new(&request);
        result.result = "Synthetic answer".into();
        result.messages = vec![AIMessage::text(result.result.clone(), "synthetic")];
        result.cost = 0.125;
        let claim = store
            .claim(completed.inference_id)
            .await?
            .expect("queued turn");
        store.finish(&claim.lease, &result, false).await?;
        let claim = store
            .claim(unacknowledged.inference_id)
            .await?
            .expect("queued turn");
        let mut recovered = AIResult::new(&unacknowledged_request);
        recovered.result = "Recovered synthetic answer".into();
        store.finish(&claim.lease, &recovered, false).await?;
        let mut tx = pool.begin().await?;
        assert!(
            execution::record_outcome(&store, &mut tx, completed.inference_id, completed_lease)
                .await?
                .is_some()
        );
        tx.commit().await?;
        sqlx::query(
            "UPDATE public.tasks SET lease_expires_at=clock_timestamp()-interval '1 second'
             WHERE id=ANY($1)",
        )
        .bind(&[completed.claim.task_id, late.claim.task_id][..])
        .execute(&pool)
        .await?;
        sqlx::query(
            "UPDATE public.tasks SET lease_expires_at=(
               SELECT completed_at FROM public.llm_inference_attempts WHERE inference_id=$2
             ) WHERE id=$1",
        )
        .bind(unacknowledged.claim.task_id)
        .bind(unacknowledged.inference_id)
        .execute(&pool)
        .await?;
        let claim = store.claim(late.inference_id).await?.expect("queued turn");
        let mut late_result = AIResult::new(&late_request);
        late_result.result = "Late synthetic answer".into();
        store.finish(&claim.lease, &late_result, false).await?;
        sqlx::query(
            "UPDATE public.tasks SET status='ERROR',cancel_requested=true,
                 last_error='Synthetic operator stop',feedback='Synthetic operator stop' WHERE id=$1",
        )
        .bind(cancelled.claim.task_id)
        .execute(&pool)
        .await?;
        let mut tx = pool.begin().await?;
        sqlx::query(
            "UPDATE public.tasks SET status='ERROR',lease_token=NULL,lease_owner=NULL,
              lease_expires_at=NULL,last_error='Synthetic force termination' WHERE id=$1",
        )
        .bind(detached.claim.task_id)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "UPDATE public.task_attempts SET status='CANCELLED',finished_at=clock_timestamp()
             WHERE id=$1",
        )
        .bind(detached.claim.attempt_id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        assert!(
            reconcile(&pool, &store, completed.claim.task_id, false, None)
                .await?
                .is_none()
        );
        assert!(
            reconcile(&pool, &store, cancelled.claim.task_id, false, None)
                .await?
                .is_none()
        );
        assert!(
            reconcile(&pool, &store, unacknowledged.claim.task_id, false, None)
                .await?
                .is_none()
        );
        assert!(
            reconcile(&pool, &store, late.claim.task_id, false, None)
                .await?
                .is_none()
        );
        finish_closed_attempts(&pool, &store).await?;

        let (status, revision, cost, result, owner): (String, i32, f64, Value, Option<String>) =
            sqlx::query_as(
                "SELECT status::text,revision,cost,execution_result,lease_owner
                 FROM public.tasks WHERE id=$1",
            )
            .bind(completed.claim.task_id)
            .fetch_one(&pool)
            .await?;
        assert_eq!(status, "SUCCESS");
        assert_eq!(cost, 0.375);
        assert_eq!(result["schema_version"], "galaris.execution-result/v2");
        assert_eq!(result["result"], "Synthetic answer");
        assert!(owner.is_none());
        let (attempt_status, attempt_cost): (String, f64) =
            sqlx::query_as("SELECT status,cost FROM public.task_attempts WHERE id=$1")
                .bind(completed.claim.attempt_id)
                .fetch_one(&pool)
                .await?;
        assert_eq!(attempt_status, "SUCCESS");
        assert_eq!(attempt_cost, 0.125);
        assert!(
            reconcile(&pool, &store, completed.claim.task_id, false, None)
                .await?
                .is_none()
        );
        let revision_after_replay: i32 =
            sqlx::query_scalar("SELECT revision FROM public.tasks WHERE id=$1")
                .bind(completed.claim.task_id)
                .fetch_one(&pool)
                .await?;
        assert_eq!(revision, revision_after_replay);
        let (status, feedback, attempt_status, owner): (String, String, String, Option<String>) =
            sqlx::query_as(
                "SELECT t.status::text,t.feedback,a.status,t.lease_owner FROM public.tasks t
                 JOIN public.task_attempts a ON a.task_id=t.id WHERE t.id=$1",
            )
            .bind(cancelled.claim.task_id)
            .fetch_one(&pool)
            .await?;
        assert_eq!(status, "ERROR");
        assert_eq!(attempt_status, "CANCELLED");
        assert_eq!(feedback, "Synthetic operator stop");
        assert!(owner.is_none());
        assert_eq!(
            store.read(cancelled.inference_id).await?.status,
            InferenceState::Stopped
        );
        let (status, projection, receipt): (String, Value, Value) = sqlx::query_as(
            "SELECT t.status::text,t.execution_result,a.data#>ARRAY[$3::text,$4::text]
             FROM public.tasks t JOIN public.task_attempts a ON a.task_id=t.id
             WHERE t.id=$1 AND a.id=$2",
        )
        .bind(unacknowledged.claim.task_id)
        .bind(unacknowledged.claim.attempt_id)
        .bind(execution::RECEIPT_KEY)
        .bind(unacknowledged.inference_id.to_string())
        .fetch_one(&pool)
        .await?;
        assert_eq!(status, "SUCCESS");
        assert_eq!(projection["result"], "Recovered synthetic answer");
        assert_eq!(
            receipt,
            json!({"run_id":unacknowledged.claim.run_id,"status":"completed"})
        );
        let (status, projection): (String, Option<Value>) =
            sqlx::query_as("SELECT status::text,execution_result FROM public.tasks WHERE id=$1")
                .bind(late.claim.task_id)
                .fetch_one(&pool)
                .await?;
        assert_eq!(status, "ERROR");
        assert!(projection.is_none());
        assert_eq!(
            store.read(late.inference_id).await?.status,
            InferenceState::Completed
        );
        let inference = store
            .claim(dispatched.inference_id)
            .await?
            .expect("queued decision");
        let mut decision = AIResult::new(&dispatch_request);
        decision.structured_output = Some(json!({
            "route":"EXEC","effort":"standard","organization":"direct","language":"fr",
        }));
        store.finish(&inference.lease, &decision, false).await?;
        sqlx::query("UPDATE public.tasks SET lease_expires_at=clock_timestamp() WHERE id=$1")
            .bind(dispatched.claim.task_id)
            .execute(&pool)
            .await?;
        assert!(
            reconcile(&pool, &store, dispatched.claim.task_id, false, None)
                .await?
                .is_none()
        );
        let projection: (String, Value, Value, f64, bool, i32, String) = sqlx::query_as(
            "SELECT status::text,dispatch_result,execution_result,cost,lease_token IS NULL,
                    attempt_count,last_error FROM public.tasks WHERE id=$1",
        )
        .bind(dispatched.claim.task_id)
        .fetch_one(&pool)
        .await?;
        let (status, decision, output, cost, closed, attempts, error) = projection;
        assert_eq!(status, "ERROR");
        assert_eq!(decision["decision"]["route"], "EXEC");
        assert_eq!(
            decision["decision_inference"]["inference_id"],
            json!(dispatched.inference_id)
        );
        assert_eq!(output["success"], false);
        assert_eq!(
            output["metadata"]["dispatch_inference_id"],
            json!(dispatched.inference_id)
        );
        assert_eq!(cost, dispatched.base_cost);
        assert!(closed);
        assert_eq!(attempts, 1);
        assert_eq!(error, DISPATCH_EXPIRED);
        let next = dispatched.dispatch.as_ref().unwrap().executor_id;
        assert!(matches!(
            store.read(next).await,
            Err(crate::app::llm::store::StoreError::NotFound)
        ));

        let detached_journal = store.read(detached.inference_id).await?;
        assert_eq!(detached_journal.status, InferenceState::Stopped);
        assert!(detached_journal.attempts[0].started_at.is_none());
        let calls: i64 =
            sqlx::query_scalar("SELECT count(*) FROM public.llm_calls WHERE task_id=ANY($1)")
                .bind(
                    &[
                        completed.claim.task_id,
                        cancelled.claim.task_id,
                        unacknowledged.claim.task_id,
                        late.claim.task_id,
                        detached.claim.task_id,
                        dispatched.claim.task_id,
                    ][..],
                )
                .fetch_one(&pool)
                .await?;
        assert_eq!(calls, 0);
        Ok(())
    }

    async fn seed_dispatch(
        tx: &mut Tx<'_>,
        store: &InferenceStore,
        user: i32,
        agent: i32,
    ) -> Result<(NativeRun, InferenceRequest), Box<dyn std::error::Error>> {
        let (run, request) = dispatch_fixture(agent);
        sqlx::query(
            "INSERT INTO public.tasks (id,label,ai,cost,agent_id,requester_user_id,lease_owner)
             VALUES ($1,'Synthetic Task dispatch',false,$4,$2,$3,$5)",
        )
        .bind(run.claim.task_id)
        .bind(agent)
        .bind(user)
        .bind(run.base_cost)
        .bind(NATIVE_OWNER)
        .execute(&mut **tx)
        .await?;
        let lease = Uuid::new_v4();
        persist_dispatch_attempt(tx, &run, lease, user, None)
            .await
            .expect("synthetic CREATE lease");
        execution::submit_dispatch_in(store, tx, run.inference_id, &request, &run.claim, lease)
            .await?;
        Ok((run, request))
    }

    async fn seed_turn(
        tx: &mut Tx<'_>,
        store: &InferenceStore,
        user: i32,
        agent: i32,
    ) -> Result<(NativeRun, Uuid, InferenceRequest), Box<dyn std::error::Error>> {
        let run = NativeRun {
            inference_id: Uuid::new_v4(),
            claim: TaskClaim {
                task_id: Uuid::new_v4(),
                attempt_id: Uuid::new_v4(),
                run_id: Uuid::new_v4(),
                agent_id: agent,
                model_id: 17,
                model_code: "synthetic-anthropic".into(),
                reasoning_effort: None,
                executor_profile_effort: Some("standard".into()),
                request_limit: Some(5),
                driver: TaskDriver::ClaudeEmbedded,
            },
            base_cost: 0.25,
            dispatch: None,
        };
        let request = InferenceRequest {
            origin: run.claim.origin(),
            run_id: run.claim.run_id,
            llm_id: run.claim.model_id,
            purpose: "agent.exec".into(),
            prompt: "Synthetic draft".into(),
            system_prompt: String::new(),
            history: Vec::new(),
            parameters: ModelParameters::default(),
            output: Output::Text,
            deadline_seconds: None,
        };
        let lease = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO public.tasks (id,label,ai,cost,agent_id,requester_user_id)
             VALUES ($1,'Synthetic Task',false,$4,$2,$3)",
        )
        .bind(run.claim.task_id)
        .bind(agent)
        .bind(user)
        .bind(run.base_cost)
        .execute(&mut **tx)
        .await?;
        seed_legacy_claim(tx, &run, lease, user)
            .await
            .expect("synthetic Task lease");
        execution::reserve_operation(store, tx, run.inference_id, &request, &run.claim, lease)
            .await?;
        Ok((run, lease, request))
    }
}
