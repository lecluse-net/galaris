use std::{collections::HashMap, sync::Arc, time::Duration};

use chrono::{DateTime, Utc};
use futures_util::StreamExt;
use serde_json::{Value, json};
use sqlx::{Acquire, FromRow, PgPool, Postgres, Transaction};
use tokio::{
    task::JoinSet,
    time::Instant,
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    app::{
        harness::{
            contracts::{AIResult, InferenceError, InferenceRequest},
        },
        dispatch::{DispatchDecision, Effort, Language, Organization, Route},
        harness::claude_execution::ClaudeExecution,
        incident::{AgentRunFailure, RunOrigin, mark_work_recovered},
        llm::store::{InferenceAuthority, InferenceState, InferenceStore},
        work::{
            execution,
            inference::{WorkDriver, WorkStep, lock_work_parent_in, validate_work_parent_in},
            native_budget,
            native_plan::{
                reserve::{PlanningLease, reserve_planning_in},
                workflow::{PlanCursor, reconcile_native_plans},
            },
        },
    },
    core::params::crypto::Encryption,
};

use super::{
    ChatLink, LEASE_SECONDS, LaunchError, NATIVE_OWNER, NativeDispatch, NativeRun, catalog,
    check_capacity, effort_code, run_identity, text_turn,
};

mod active;
mod deferred;
#[cfg(test)]
pub(crate) mod historical;
pub(super) mod clarification;
mod pause;

const TICK: Duration = Duration::from_secs(1);
const CLOSED_ATTEMPT_SWEEP: Duration = Duration::from_secs(5);
const DISPATCH_EXPIRED: &str =
    "The native Work dispatch lease expired before execution was reserved.";
const DISPATCH_CANCELLED: &str =
    "Native Work dispatch ended without reserving execution after cancellation.";

type Tx<'a> = Transaction<'a, Postgres>;

#[derive(FromRow)]
struct OwnedWork {
    work_id: Uuid,
    attempt_id: Uuid,
    agent_id: i32,
    requester_user_id: Option<i32>,
    lease_token: Uuid,
    lease_until: Option<DateTime<Utc>>,
    status: String,
    expired: bool,
    renewal_due: bool,
    paused: bool,
    pause_requested_by:Option<i32>,
    cancelled: bool,
    deleted: bool,
    planned_leaf: bool,
    chat_work: bool,
    api_source: bool,
    chat_link: Option<Uuid>,
    chat_role: Option<Value>,
    model_fallback_used: Option<bool>,
    work_plan: Option<Value>,
    error: Option<String>,
    native_run: Value,
    resumed_execution: bool,
    synthesis: bool,
    waiting_for_tool: Option<Uuid>,
    waiting_for_process: Option<Uuid>,
    tool_receipts: Option<Value>,
    tool_context: Option<Value>,
    has_mutations: bool,
    matching_binding: bool,
    acknowledged: Option<Value>,
    deferred: bool,
}

impl OwnedWork {
    fn interrupted_tool_turn(&self, run: &NativeRun) -> bool {
        self.expired && !self.stopped(WorkStep::Execute) && self.matching_binding
            && !self.planned_leaf && !self.chat_work && !self.synthesis
            && run.dispatch.is_none() && run.claim.driver == WorkDriver::Internal
            && self.tool_receipts.as_ref().is_some_and(|proof| proof["recovery"].is_string())
    }

    fn retains_owner(&self) -> bool {
        self.planned_leaf || self.chat_work
    }

    fn chat_link(&self) -> Result<Option<ChatLink>, InferenceError> {
        if !self.chat_work {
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
        if run.claim.work_id != self.work_id
            || run.claim.attempt_id != self.attempt_id
            || run.claim.agent_id != self.agent_id
            || !run.base_cost.is_finite()
            || run.base_cost < 0.0
        {
            return Err(InferenceError::Forbidden);
        }
        Ok(run)
    }

    fn stopped(&self, step: WorkStep) -> bool {
        let expected = match step {
            WorkStep::Dispatch => "CREATE",
            WorkStep::Execute => "EXEC",
            WorkStep::Planning | WorkStep::PlanningRecovery | WorkStep::Synthesis => "PLAN",
        };
        self.status != expected || self.paused || self.cancelled || self.deleted
    }
}

struct ManualTurn {
    run: NativeRun,
    lease_token: Uuid,
    request: InferenceRequest,
}

enum Resolution {
    Retry,
    NeedsSlot,
    Waiting,
    Closed,
    Manual(Box<ManualTurn>),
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
    let mut clock = crate::app::signals::WORK.clock(TICK);
    let mut next_sweep = Instant::now();
    let mut watched = active::Active::default();
    let mut plans = PlanCursor::default();
    let mut approval_cursor = None;
    let mut approval_recheck: Option<Instant> = None;
    let mut collaboration_cursor = None;
    let mut recoveries = JoinSet::new();
    loop {
        tokio::select! {
            biased;
            _ = shutdown.cancelled() => break,
            joined = recoveries.join_next(), if !recoveries.is_empty() => {
                match joined {
                    Some(Ok(cursor)) => collaboration_cursor = cursor,
                    Some(Err(_)) => tracing::warn!("Work collaboration recovery task stopped"),
                    None => {}
                }
            }
            joined = active.join_next_with_id(), if !active.is_empty() => {
                watched.slot_available();
                clock.after(Duration::ZERO);
                let job = match joined {
                    Some(Ok((id, ()))) => id,
                    Some(Err(error)) => {
                        tracing::error!("A Work Claude worker stopped unexpectedly");
                        error.id()
                    }
                    None => continue,
                };
                if let Some(work) = scheduled.remove(&job) {
                    watched.remove(work);
                }
            }
            _ = watched.changed() => clock.after(Duration::ZERO),
            _ = clock.tick() => {
                if Instant::now() >= next_sweep {
                    if let Err(error) = clarification::expire(&pool,&store,encryption.as_deref()).await {
                        clock.retry();
                        tracing::warn!(%error, "Could not expire pending Work clarifications");
                    }
                    if let Err(error) = finish_closed_attempts(&pool, &store).await {
                        clock.retry();
                        tracing::warn!(%error, "Could not stop queued Claude turns of closed WorkItems");
                    }
                    // Never let slow reconciliation hold up active lease renewals.
                    if recoveries.is_empty() {
                        let pool = pool.clone();
                        let mut cursor = collaboration_cursor;
                        recoveries.spawn(async move {
                            if let Err(error) = super::super::collaboration::recover(&pool, &mut cursor).await {
                                tracing::warn!(sqlstate=?error.as_database_error().and_then(|e|e.code()), "Work collaboration recovery failed");
                            }
                            cursor
                        });
                    }
                    next_sweep = Instant::now() + CLOSED_ATTEMPT_SWEEP;
                } else {
                    clock.after(next_sweep.saturating_duration_since(Instant::now()));
                }
                let candidates = match active::owned_work_items(&pool).await {
                    Ok(candidates) => candidates,
                    Err(error) => {
                        clock.retry();
                        tracing::warn!(%error, "Could not read the native Work queue");
                        continue;
                    }
                };
                watched.retain(&candidates);
                let mut sleeping_plans = Vec::new();
                let mut pending = Vec::new();
                let mut waiting_for_slot = Vec::new();
                for candidate in candidates {
                    if shutdown.is_cancelled() {
                        break;
                    }
                    let work_id = candidate.id;
                    if !watched.ready(&pool, &candidate) {
                        if candidate.plan {
                            sleeping_plans.push(candidate.lease);
                        }
                        continue;
                    }
                    if candidate.plan {
                        continue;
                    }
                    let permit = crate::core::health::rollout::enter();
                    let running = scheduled.values().any(|id| *id == work_id);
                    let may_start = permit.is_some() && !running;
                    if candidate.external {
                        if running {
                            continue;
                        }
                        if permit.is_none() {
                            // A cancelled handover has no completion event.
                            clock.retry();
                        } else if candidate.retired {
                            if let Err(error) = super::external::retire(&pool, work_id, candidate.lease).await {
                                clock.retry();
                                tracing::warn!(%work_id, ?error, "Could not retire an external Work attempt");
                            }
                        } else if may_start {
                            let pool = pool.clone();
                            let key = encryption.clone();
                            let shutdown = shutdown.child_token();
                            let job = active.spawn(async move {
                                let _permit = permit;
                                if let Err(error) = super::external::run(&pool, work_id, key.as_deref(), shutdown).await {
                                    tracing::warn!(%work_id, ?error, "Could not reconcile an external Work attempt");
                                }
                            });
                            scheduled.insert(job.id(), work_id);
                        } else if candidate.expired {
                            waiting_for_slot.push(candidate.lease);
                        } else if candidate.urgent {
                            pending.push(candidate);
                        }
                        continue;
                    }
                    match reconcile(&pool, &store, work_id, may_start, encryption.as_deref()).await {
                        Ok(Resolution::Manual(turn)) => {
                            let executor = executor.clone();
                            let pool = pool.clone();
                            let store = store.clone();
                            // Stop admission on shutdown. Work and inference controls
                            // still cancel an active SDK turn through its monitor.
                            let shutdown = CancellationToken::new();
                            let job = active.spawn(async move {
                                let _permit = permit;
                                let id = turn.run.inference_id;
                                if let Err(error) = run_manual(&pool, &store, executor.as_deref(), *turn, shutdown).await {
                                    tracing::warn!(inference_id = %id, %error, "Work Claude inference awaits reconciliation");
                                }
                            });
                            scheduled.insert(job.id(), work_id);
                        }
                        Ok(Resolution::Waiting) => {}
                        Ok(Resolution::Closed) => watched.remove(work_id),
                        Ok(Resolution::NeedsSlot) if running => {}
                        Ok(Resolution::NeedsSlot) if permit.is_some() => watched.needs_slot(work_id),
                        Ok(Resolution::Retry | Resolution::NeedsSlot) => {
                            watched.remove(work_id);
                            clock.retry();
                        }
                        Err(error) => {
                            watched.remove(work_id);
                            clock.retry();
                            tracing::warn!(%work_id, %error, "Could not reconcile a native Work");
                        }
                    }
                }
                if !pending.is_empty() {
                    match active::renew_pending(&pool, &pending).await {
                        Ok(count) if count == pending.len() as u64 => {}
                        Ok(_) => clock.retry(), // A concurrent lock or a changed generation.
                        Err(error) => {
                            clock.retry();
                            tracing::warn!(%error, "Could not renew pending external Work leases");
                        }
                    }
                }
                let recheck_permissions = approval_cursor.is_some()
                    || approval_recheck.is_none_or(|at| at <= Instant::now());
                let waiting = match active::waiting(
                    &pool, encryption.is_some(), &sleeping_plans, &waiting_for_slot, recheck_permissions,
                ).await {
                    Ok(waiting) => waiting,
                    Err(error) => {
                        clock.retry();
                        tracing::warn!(%error, "Could not read the parked Work queues");
                        // A failed discovery must not suppress plan heartbeats.
                        active::Waiting { plans: true, ..Default::default() }
                    }
                };
                let reschedule = waiting.may_reschedule();
                if waiting.children.len() == 32 || waiting.remote.len() == 32 {
                    clock.retry();
                }
                if let Some(key) = encryption.as_deref() {
                    match super::external::waiting::wake(
                        &pool, key, waiting.children, waiting.remote,
                    ).await {
                        Ok(false) => {}
                        Ok(true) => clock.retry(),
                        Err(error) => {
                            clock.retry();
                            tracing::warn!(?error, "Could not reconcile managed runtime authorizations");
                        }
                    }
                }
                if waiting.plans {
                    match reconcile_native_plans(
                        &pool, &store, encryption.as_deref(), &sleeping_plans, &mut plans,
                    ).await {
                        Ok((retry, skipped)) => {
                            for id in skipped {
                                watched.remove(id);
                            }
                            if retry {
                                clock.retry();
                            }
                        }
                        Err(error) => {
                            clock.retry();
                            tracing::warn!(?error, "Could not reconcile native Work plans");
                        }
                    }
                } else {
                    plans = PlanCursor::default();
                }
                for id in waiting.deferred {
                    if let Err(error) = deferred::process(&pool, &store, encryption.as_deref(), id).await {
                        clock.retry();
                        tracing::warn!(work_id=%id,%error,"Could not release a deferred Work phase");
                    }
                }
                if !waiting.approvals {
                    approval_cursor = None;
                    if recheck_permissions {
                        approval_recheck = None;
                    }
                } else if let Err(error) = super::retry::wake_approvals(&pool, &mut approval_cursor).await {
                    approval_recheck = None;
                    clock.retry();
                    tracing::warn!(?error, "Could not reconcile pending Work approvals");
                } else if approval_cursor.is_none() {
                    // The completed page checked all parked grants. A decision
                    // still wakes us immediately, even during this interval.
                    approval_recheck = Some(Instant::now() + crate::app::signals::fallback(TICK)
                        .min(Duration::from_secs(10)));
                }
                if let Some(at) = approval_recheck {
                    clock.after(at.saturating_duration_since(Instant::now()));
                }
                // A just-resolved approval can be retried in this same sweep.
                if (waiting.approvals || waiting.retries)
                    && let Err(error) = super::retry::reconcile(&pool, &store, encryption.as_deref()).await
                {
                    clock.retry();
                    tracing::warn!(?error, "Could not reconcile deferred Work retries");
                }
                if approval_cursor.is_some() { clock.retry(); }
                if collaboration_cursor.is_some() { clock.after(CLOSED_ATTEMPT_SWEEP); }
                watched.schedule(&mut clock);
                clock.deadline(if reschedule {
                    active::deadline(&pool, &waiting_for_slot).await
                } else {
                    Ok(waiting.deadline)
                });
            }
        }
    }
    // Keep leases alive during graceful shutdown, including silent calls.
    // External workers have their own shutdown and lease protocol.
    let mut tick = tokio::time::interval(TICK);
    while !active.is_empty() {
        tokio::select! {
            joined = active.join_next_with_id() => {
                if let Some(result) = joined {
                    let id = result.map_or_else(|error| error.id(), |(id, ())| id);
                    scheduled.remove(&id);
                }
            }
            _ = tick.tick() => {
                for &work_id in scheduled.values() {
                    if let Err(error) = reconcile(&pool, &store, work_id, false, encryption.as_deref()).await {
                        tracing::warn!(%work_id, %error, "Could not reconcile a draining Work");
                    }
                }
            }
        }
    }
}

async fn reconcile(
    pool: &PgPool,
    store: &InferenceStore,
    work_id: Uuid,
    may_start: bool,
    encryption: Option<&Encryption>,
) -> Result<Resolution, InferenceError> {
    let mut tx = pool.begin().await.map_err(storage)?;
    let Some(work) = lock_owned(&mut tx, work_id).await? else {
        return Ok(Resolution::Retry);
    };
    let mut run = work.run()?;
    let step = run_step(&run);
    let parent_revoked = if work.planned_leaf {
        match validate_work_parent_in(&mut tx, work_id).await {
            Ok(()) => false,
            Err(InferenceError::Forbidden) => true,
            Err(error) => return Err(error),
        }
    } else {
        false
    };
    if let Some(user)=work.pause_requested_by && pause::park(&mut tx,store,&work,&run,user).await? {
        tx.commit().await.map_err(storage)?;
        return Ok(Resolution::Waiting);
    }
    let contribution_revoked = work.synthesis
        && !super::delegation::synthesis(&mut tx, work_id, work.attempt_id, work.chat_work)
            .await
            .map_err(storage)?;
    // A revoked API grant also forbids publication of a completed SDK answer.
    // Close its exact lease even when the inference already settled as interrupted.
    let api_revoked = work.api_source
        && !super::openai::valid_source(&mut tx, work_id, work.agent_id).await.map_err(storage)?;
    let stopped = work.stopped(step) || parent_revoked || contribution_revoked || api_revoked;
    if let Some(request) = work.waiting_for_tool {
        let pending = !stopped && !work.expired
            && crate::app::mcp::native::pending(&mut tx,request).await?;
        store.wake_tool_in(&mut tx,run.inference_id,request,pending).await.map_err(storage)?;
    }
    if work.expired || stopped {
        let preserve_call_accounting =
            run.dispatch.is_some() || work.planned_leaf || contribution_revoked || api_revoked
                || work.interrupted_tool_turn(&run);
        let mut terminal = if !stopped || preserve_call_accounting {
            recover_expired_result(&mut tx, store, &work, &run, !stopped).await?
        } else {
            None
        };
        if terminal.is_some() {
            run.restore_dispatch(&mut tx, work_id).await?;
        }
        if !stopped && let Some(result) = &terminal {
            settle(&mut tx, store, &work, &run, result, false, encryption).await?;
            tx.commit().await.map_err(storage)?;
            return Ok(Resolution::Closed);
        }
        if preserve_call_accounting && terminal.is_none() {
            if !stopped {
                terminal = recover_expired_result(&mut tx, store, &work, &run, false).await?;
            }
            if terminal.is_none()
                && matches!(
                    store
                        .status_in(&mut tx, run.inference_id)
                        .await
                        .map_err(storage)?,
                    InferenceState::Running | InferenceState::Pausing | InferenceState::Stopping
                )
            {
                // The worker observes the revoked Work and finalizes provider
                // accounting. Keep only the source receipt open until then.
                tx.commit().await.map_err(storage)?;
                return Ok(Resolution::Waiting);
            }
        }
        if run.claim.driver == WorkDriver::ClaudeEmbedded {
            stop_pending_claude(&mut tx, store, &run, work.lease_token).await?;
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
                    dispatch_projection(
                        &run,
                        dispatch,
                        result,
                        work.lease_token,
                        Some(reason),
                        work.chat_work,
                    )
                    .0
                });
                let total_cost = run.base_cost + result.cost;
                (projection, result.cost, total_cost)
            })
            .filter(|(_, cost, total)| *cost >= 0.0 && total.is_finite());
        close_revoked(&mut tx, &work, stopped, accounting).await?;
        if contribution_revoked {
            super::delegation::close_failed_contribution(&mut tx, work_id)
                .await
                .map_err(storage)?;
        }
        tx.commit().await.map_err(storage)?;
        return Ok(Resolution::Closed);
    }
    if work.renewal_due {
        renew(&mut tx, &work).await?;
    }
    if let Some(child) = work.waiting_for_process {
        wake_process(&mut tx, store, &work, &run, child).await?;
    }
    if let Some(result) =
        execution::record_outcome(store, &mut tx, run.inference_id, work.lease_token).await?
    {
        run.restore_dispatch(&mut tx, work_id).await?;
        settle(&mut tx, store, &work, &run, &result, true, encryption).await?;
        tx.commit().await.map_err(storage)?;
        return Ok(Resolution::Closed);
    }
    let resolution = if run.claim.driver != WorkDriver::ClaudeEmbedded {
        Resolution::Waiting
    } else if !may_start {
        Resolution::NeedsSlot
    } else if let Some(request) = store
            .queued_request_in(&mut tx, run.inference_id)
            .await
            .map_err(storage)?
    {
        Resolution::Manual(Box::new(ManualTurn {
            request: serde_json::from_value(request).map_err(storage)?,
            run,
            lease_token: work.lease_token,
        }))
    } else {
        Resolution::Waiting
    };
    tx.commit().await.map_err(storage)?;
    Ok(resolution)
}


/// The upstream Work owns the original service receipt. A coordinator
/// reaching a terminal state permits continuation, never a second launch.
async fn wake_process(
    tx: &mut Tx<'_>,
    store: &InferenceStore,
    work: &OwnedWork,
    run: &NativeRun,
    child: Uuid,
) -> Result<(), InferenceError> {
    let waiting = sqlx::query(
        "SELECT id FROM public.work WHERE id=$1 AND parent_id=$2 AND source_work_id=$2
           AND agent_id=$3 AND NOT ai AND data#>>'{awaiting_reply,kind}'='process'
           AND status NOT IN ('SUCCESS','ERROR') AND deleted_at IS NULL FOR SHARE",
    )
    .bind(child)
    .bind(work.work_id)
    .bind(work.agent_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(storage)?;
    if waiting.is_some() {
        return Ok(());
    }
    let owner = work.requester_user_id.ok_or(InferenceError::Forbidden)?;
    let values = crate::core::params::lock_stored_values(tx, super::SCHEDULER_PARAMS)
        .await
        .map_err(storage)?;
    let policy = catalog::load_policy(tx, run.claim.driver.code())
        .await
        .map_err(|_| InferenceError::Storage)?;
    match super::reserve_slot(
        tx,
        work.work_id,
        work.agent_id,
        owner,
        policy.max_parallel_work_items,
        &values,
    )
    .await
    {
        Ok(()) => (),
        Err(LaunchError::Conflict) => return Ok(()),
        Err(_) => return Err(InferenceError::Storage),
    }
    let update = sqlx::query(
        "UPDATE public.work_attempts SET data=data-'native_process_wait'
         WHERE id=$1 AND data->'native_process_wait'=to_jsonb($2::uuid)",
    )
    .bind(work.attempt_id)
    .bind(child)
    .execute(&mut **tx)
    .await
    .map_err(storage)?;
    if update.rows_affected() != 1 {
        return Err(InferenceError::Forbidden);
    }
    store
        .wake_tool_in(tx, run.inference_id, child, false)
        .await
        .map_err(storage)
}

async fn lock_owned(tx: &mut Tx<'_>, work_id: Uuid) -> Result<Option<OwnedWork>, InferenceError> {
    lock_work_parent_in(tx, work_id).await?;
    sqlx::query_as(
        "SELECT t.id AS work_id,a.id AS attempt_id,t.agent_id,t.requester_user_id,t.lease_token,t.status::text,
                t.lease_expires_at AS lease_until,
                COALESCE(t.lease_expires_at<=clock_timestamp(),true) AS expired,
                COALESCE(t.lease_expires_at<=clock_timestamp()+interval '20 seconds',false) AS renewal_due,
                CASE WHEN t.paused AND pg_input_is_valid(a.data->>'native_pause_by','integer') THEN (a.data->>'native_pause_by')::integer END AS pause_requested_by,
                t.paused,t.cancel_requested AS cancelled,t.deleted_at IS NOT NULL AS deleted,
                (t.parent_id IS NOT NULL
                 OR COALESCE(a.data ? 'native_plan_parent', false)) AS planned_leaf,
                COALESCE(a.data ? 'native_chat_work_link',false) AS chat_work,
                COALESCE(t.message_platform='openai' OR t.data ? 'native_openai',false) AS api_source,
                CASE WHEN pg_input_is_valid(a.data->>'native_chat_work_link','uuid')
                     THEN (a.data->>'native_chat_work_link')::uuid END AS chat_link,
                a.data->'native_chat_work_role_id' AS chat_role,
                CASE WHEN a.data->'native_exec_forced'='true'::jsonb
                           OR (a.phase='DISPATCH' AND a.data#>'{agent_run,execution_inference_id}' IS NOT NULL)
                     THEN a.data#>>'{agent_run,effort}'='high'
                      AND a.data#>>'{agent_run,executor_profile_effort}'='standard'
                END AS model_fallback_used,
                t.data->'work_plan' AS work_plan,
                t.last_error AS error,a.data->'native_text' AS native_run,
                a.data ? 'native_retry_of' AS resumed_execution,
                a.data ? 'native_synthesis_children' AS synthesis,
                (a.data#>>'{native_wait,request_id}')::uuid AS waiting_for_tool,
                (a.data->>'native_process_wait')::uuid AS waiting_for_process,
                a.data->'native_tools' AS tool_receipts,
                a.data->'native_context' AS tool_context,
                EXISTS (SELECT FROM public.work_attempts m WHERE m.work_id=a.work_id AND m.data ? 'native_mutations'
                    AND m.data#>'{agent_run,request_run_id}'=a.data#>'{agent_run,request_run_id}') AS has_mutations,
                COALESCE(t.data->'_agent_run_identity'=a.data->'agent_run',false) AS matching_binding,
                a.data#>ARRAY[$3::text,a.data#>>'{native_text,inference_id}'] AS acknowledged,
                false AS deferred
         FROM public.work t
         JOIN public.work_attempts a ON a.work_id=t.id AND a.lease_token=t.lease_token
         WHERE t.id=$1 AND t.lease_owner=$2 AND a.worker_id=$2 AND a.status='CLAIMED'
           AND a.finished_at IS NULL AND a.data ? 'native_text'
           AND NOT EXISTS (SELECT FROM public.work_attempts newer WHERE newer.work_id=t.id
                            AND newer.attempt_number>a.attempt_number)
         FOR NO KEY UPDATE OF t,a SKIP LOCKED",
    )
    .bind(work_id)
    .bind(NATIVE_OWNER)
    .bind(execution::RECEIPT_KEY)
    .fetch_optional(&mut **tx)
    .await
    .map_err(storage)
}

async fn renew(tx: &mut Tx<'_>, work: &OwnedWork) -> Result<(), InferenceError> {
    sqlx::query(
        "UPDATE public.work SET lease_expires_at=clock_timestamp()+make_interval(secs=>$3::integer)
         WHERE id=$1 AND lease_token=$2 AND status=$4::workstatus AND NOT paused
           AND NOT cancel_requested AND deleted_at IS NULL
           AND lease_expires_at>clock_timestamp()
           AND lease_expires_at<=clock_timestamp()+interval '20 seconds'",
    )
    .bind(work.work_id)
    .bind(work.lease_token)
    .bind(LEASE_SECONDS)
    .bind(&work.status)
    .execute(&mut **tx)
    .await
    .map_err(storage)?;
    Ok(())
}

async fn recover_expired_result(
    tx: &mut Tx<'_>,
    store: &InferenceStore,
    work: &OwnedWork,
    run: &NativeRun,
    accept_receipt: bool,
) -> Result<Option<AIResult>, InferenceError> {
    let Some(lease_until) = work.lease_until.filter(|_| work.matching_binding) else {
        return Ok(None);
    };
    let terminal = if work.acknowledged.is_some() || !accept_receipt {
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
        || !same_operation(&authority, run, work.lease_token)
        || authority.requester_user_id != work.requester_user_id
    {
        return Ok(None);
    }
    let receipt = json!({"run_id":run.claim.run_id,"status":status});
    if let Some(acknowledged) = &work.acknowledged {
        // The original receipt was validated under an active source lease.
        return Ok((*acknowledged == receipt).then_some(result));
    }
    // Both leases can expire while the host is offline. The interrupted
    // attempt then settles after the Work cutoff. Record only its identity
    // and cost for explicit retry. A late model answer is never published.
    let interruption = !accept_receipt && status == InferenceState::Interrupted
        && !result.success && work.interrupted_tool_turn(run);
    if !accept_receipt && !interruption {
        return Ok(Some(result));
    }
    if !interruption && run.dispatch.is_none() && (status != InferenceState::Completed || !result.success) {
        return Ok(None);
    }
    // Record the receipt under the source lock without reviving the lease.
    let updated = sqlx::query(
        "UPDATE public.work_attempts SET data=jsonb_set(
            data, ARRAY[$4::text], COALESCE(data->$4,'{}'::jsonb) || jsonb_build_object($5::text,$6::jsonb)
         ) WHERE id=$1 AND lease_token=$2 AND worker_id=$3 AND status='CLAIMED'
           AND (data->$4 IS NULL OR jsonb_typeof(data->$4)='object')",
    )
    .bind(work.attempt_id)
    .bind(work.lease_token)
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
            "work",
            &run.claim.work_id.to_string(),
            &operation_proof(run, lease_token),
        )
        .await
        .map_err(storage)?;
    Ok(())
}

/// Force termination can finalize the Work before this runtime wakes. Its
/// finished attempt still carries the exact immutable native operation proof.
async fn finish_closed_attempts(
    pool: &PgPool,
    store: &InferenceStore,
) -> Result<(), InferenceError> {
    let mut tx = pool.begin().await.map_err(storage)?;
    let queued: Vec<(Uuid, Uuid, sqlx::types::Json<NativeRun>)> = sqlx::query_as(
        "SELECT a.id, a.lease_token, a.data->'native_text'
         FROM public.llm_inferences i
         JOIN public.work_attempts a ON a.id = CASE
             WHEN pg_input_is_valid(i.authority#>>'{origin_claim,claim,attempt_id}','uuid')
             THEN (i.authority#>>'{origin_claim,claim,attempt_id}')::uuid END
         WHERE i.status='queued' AND i.authority @> '{\"manual_driver\":true,\"source_kind\":\"work\"}'::jsonb
           AND a.worker_id=$1 AND a.finished_at IS NOT NULL AND a.status <> 'CLAIMED'
           AND a.data #>> '{native_text,inference_id}' = i.id::text
         ORDER BY i.created_at,i.id LIMIT 20 FOR SHARE OF a SKIP LOCKED",
    )
    .bind(NATIVE_OWNER)
    .fetch_all(&mut *tx)
    .await
    .map_err(storage)?;
    for (attempt_id, lease_token, run) in queued {
        if run.claim.attempt_id == attempt_id && run.claim.driver == WorkDriver::ClaudeEmbedded {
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

fn run_step(run: &NativeRun) -> WorkStep {
    if run.dispatch.is_some() {
        WorkStep::Dispatch
    } else {
        WorkStep::Execute
    }
}

pub(super) fn same_operation(authority: &InferenceAuthority, run: &NativeRun, lease: Uuid) -> bool {
    authority.manual_driver == (run.claim.driver == WorkDriver::ClaudeEmbedded)
        && authority.source_kind.as_deref() == Some("work")
        && authority.source_id.as_deref() == Some(run.claim.work_id.to_string().as_str())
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
    work: &OwnedWork,
    run: &NativeRun,
    result: &AIResult,
    lease_active: bool,
    encryption: Option<&Encryption>,
) -> Result<(), InferenceError> {
    if let Some(dispatch) = &run.dispatch {
        settle_dispatch(
            tx,
            store,
            work,
            run,
            dispatch,
            result,
            lease_active,
            encryption,
        )
        .await
    } else {
        if result.success
            && let Err(error)=execution::verify_publication(tx,&run.claim,work.lease_token,
                work.tool_receipts.as_ref(),work.tool_context.as_ref(),encryption).await
        {
            if matches!(error,InferenceError::Storage){return Err(error);}
            let mut denied=result.clone();
            denied.messages.clear();
            denied.fail(InferenceError::Forbidden);
            return complete(tx,work,run,&denied,!lease_active).await;
        }
        complete(tx, work, run, result, !lease_active).await
    }
}

async fn settle_dispatch(
    tx: &mut Tx<'_>,
    store: &InferenceStore,
    work: &OwnedWork,
    run: &NativeRun,
    dispatch: &NativeDispatch,
    result: &AIResult,
    lease_active: bool,
    encryption: Option<&Encryption>,
) -> Result<(), InferenceError> {
    // Both physical Decision legs belong to this dispatch attempt, even if a
    // billable primary response was rejected and one text fallback succeeded.
    let accounted;
    let result = if dispatch.decision_questions.is_some() {
        accounted = AIResult { cost: store.read_in(tx, run.inference_id).await.map_err(storage)?.cost,
            ..result.clone() };
        &accounted
    } else { result };
    let mut attempt_cost = result.cost;
    let mut total_cost = run.base_cost + attempt_cost;
    if !total_cost.is_finite() || result.cost < 0.0 {
        return Err(InferenceError::Storage);
    }
    let (mut dispatch_result, mut error) = dispatch_projection(
        run,
        dispatch,
        result,
        work.lease_token,
        (!lease_active).then_some(DISPATCH_EXPIRED),
        work.chat_work,
    );
    if let Some(projection) = &mut dispatch_result {
        crate::app::work::result_content::compact(tx, work.work_id, run.inference_id, projection)
            .await.map_err(storage)?;
    }
    if lease_active && dispatch_result.is_some() {
        match catalog::dispatch_targets(tx, work.agent_id).await {
            Ok(current) if dispatch.targets.as_ref() == Some(&current) => {}
            Err(LaunchError::Storage(_)) => return Err(InferenceError::Storage),
            outcome => {
                return deferred::deny(tx, work, dispatch_result.as_ref(), result,
                    attempt_cost, total_cost, outcome.err().and_then(|error| error.missing_model())).await;
            }
        }
    }
    if lease_active && work.chat_work && !work.deferred
        && let Some(projection) = dispatch_result.as_mut()
        && projection["decision"]["organization"] == "clarify"
        && dispatch.choices.iter().any(|choice| {
            projection["decision"]["route"] == json!(choice.route)
                && projection["decision"]["effort"] == json!(choice.effort)
        })
    {
        let mut savepoint = tx.begin().await.map_err(storage)?;
        match clarification::park(&mut savepoint, work, projection, attempt_cost, total_cost).await {
            Ok(()) => return savepoint.commit().await.map_err(storage),
            Err(InferenceError::Storage) => return Err(InferenceError::Storage),
            Err(_) => {
                savepoint.rollback().await.map_err(storage)?;
                error = Some("The clarification could not be delivered.".into());
            }
        }
    }
    let planning = lease_active
        && native_plan_decision(dispatch, result)
        && dispatch_result.as_ref().is_some_and(|projection| {
            projection["decision"]["clarification_questions"] == json!([])
        });
    let mut executor_target = None;
    if lease_active && (planning || error.is_none()) {
        let reservation = if work.deferred || !planning {
            deferred::reserve(tx, work, dispatch_result.as_ref(), dispatch, encryption).await
        } else {
            native_budget::admit(tx, work.work_id).await.map(|_| None)
        };
        match reservation {
            Ok(target) => executor_target = target,
            Err(
                LaunchError::Conflict | LaunchError::Inference(InferenceError::BudgetExhausted),
            ) => {
                if planning {
                    attempt_cost = store
                        .read_in(tx, run.inference_id)
                        .await
                        .map_err(storage)?
                        .cost;
                    total_cost = run.base_cost + attempt_cost;
                    if !total_cost.is_finite() || attempt_cost < 0.0 {
                        return Err(InferenceError::Storage);
                    }
                }
                return deferred::park(
                    tx,
                    work,
                    dispatch_result.as_ref().ok_or(InferenceError::Storage)?,
                    attempt_cost,
                    total_cost,
                )
                .await;
            }
            Err(LaunchError::Storage(_) | LaunchError::Inference(InferenceError::Storage)) => {
                return Err(InferenceError::Storage);
            }
            Err(error) => {
                return deferred::deny(
                    tx,
                    work,
                    dispatch_result.as_ref(),
                    result,
                    attempt_cost,
                    total_cost,
                    error.missing_model(),
                )
                .await;
            }
        }
    }
    if planning && let Some(projection) = dispatch_result.as_mut() {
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
            work,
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
                let message = match reason {
                    InferenceError::MissingModel(setting) => setting.message(language_code(dispatch.language)).to_owned(),
                    _ => reason.to_string(),
                };
                projection["policy_notes"] = json!([message]);
                error = Some(message);
            }
        }
    }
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
            work,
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
            work,
            dispatch,
            attempt_cost,
            total_cost,
            &dispatch_result,
            executor_target.ok_or(InferenceError::Forbidden)?,
        )
        .await
    }
}

pub(super) fn dispatch_projection(
    run: &NativeRun,
    dispatch: &NativeDispatch,
    result: &AIResult,
    lease: Uuid,
    cannot_handoff: Option<&str>,
    chat_work: bool,
) -> (Option<Value>, Option<String>) {
    let resolved = if result.success {
        result.structured_output.clone().and_then(|mut value| {
            if let Some(questions) = &dispatch.decision_questions {
                return super::decision::decode(value, questions, &dispatch.choices);
            }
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
            "Native Work dispatch did not return a valid decision.".into()
        } else {
            failure_message(result, lease)
        };
        return (None, Some(error));
    };
    let direct = dispatch.choices.contains(&decision.choice)
        && decision.choice.route == Route::Exec
        && matches!(decision.organization, Organization::Direct | Organization::Tracked)
        && decision.clarification_questions.is_empty()
        && (dispatch.decision_questions.is_some() || canonical_direct(result, decision.choice.effort));
    let error = if let Some(reason) = cannot_handoff {
        Some(reason.into())
    } else if !direct {
        Some(
            if chat_work {
                "Native Chat WorkItems currently require an admitted text execution decision."
            } else {
                "Native Work dispatch requires an admitted execution decision."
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
    let decision_contract = if dispatch.decision_questions.is_some() {
        "galaris.decision-result/v1"
    } else {
        "galaris.dispatcher.active/v5"
    };
    // The Work receipt references a single logical inference. Physical
    // provider attempts and their individual costs stay in the LLM journal.
    let digest=hex::encode(<sha2::Sha256 as sha2::Digest>::digest(dispatch.executor.prompt.as_bytes()));
    let mut projection = json!({
        "prompt": result.prompt,
        "system_prompt": result.system_prompt,
        "messages": result.messages,
        "execution_time": result.execution_time,
        "cost": result.cost,
        "tools_used": result.tools_used,
        "success": true,
        "contact_infos": dispatch.contact_infos,
        "decision": decision,
        "driver_code": run.claim.driver,
        "allowed_routes": allowed_routes,
        "policy_notes": error.iter().collect::<Vec<_>>(),
        "pipeline_policy":{
            "dispatch_choices":dispatch.choices,
            "use_planner":dispatch.choices.iter().any(|choice|choice.route==Route::Plan),
            "uses_llm_calls":true,
        },
        "decision_inference": {
            "inference_id":run.inference_id,"run_id":run.claim.run_id,
            "contract":decision_contract,"work_id":run.claim.work_id,
            "attempt_id":run.claim.attempt_id,"prompt_sha256":digest,
            "requested_model_id":run.claim.model_id,
        },
    });
    if dispatch.decision_questions.is_some() {
        projection["decision_inference"]["provider_decision"] = json!(result.structured_output);
    }
    if !dispatch.hints.is_empty() {
        projection["related"] = dispatch.hints.selected(dispatch.decision_questions.as_ref(),
            result.structured_output.as_ref().unwrap_or(&Value::Null));
    }
    (Some(projection), error)
}

fn canonical_direct(result: &AIResult, effort: Effort) -> bool {
    let Some(value) = &result.structured_output else {
        return false;
    };
    value["route"] == "EXEC"
        && value["effort"] == effort_code(effort)
        && matches!(value["organization"].as_str(),Some("direct" | "tracked"))
}

fn native_plan_decision(dispatch: &NativeDispatch, result: &AIResult) -> bool {
    if let Some(questions) = &dispatch.decision_questions {
        return result.success && result.structured_output.clone()
            .and_then(|output| super::decision::decode(output, questions, &dispatch.choices))
            .is_some_and(|decision| decision.choice.route == Route::Plan
                && decision.choice.effort == Effort::High && matches!(decision.organization,Organization::Direct | Organization::Tracked));
    }
    result.success
        && dispatch
            .choices
            .iter()
            .any(|choice| choice.route == Route::Plan && choice.effort == Effort::High)
        && result.structured_output.as_ref().is_some_and(|value| {
            value["route"] == "PLAN"
                && value["effort"] == "high"
                && matches!(value["organization"].as_str(),Some("direct" | "tracked"))
        })
}

pub(super) fn language_code(language: Language) -> &'static str {
    match language {
        Language::En => "en",
        Language::Fr => "fr",
        Language::Zh => "zh",
    }
}

async fn handoff_plan(
    tx: &mut Tx<'_>,
    store: &InferenceStore,
    work: &OwnedWork,
    dispatch: &Value,
    attempt_cost: f64,
    total_cost: f64,
    encryption: Option<&Encryption>,
) -> Result<(), InferenceError> {
    let mut savepoint = tx.begin().await.map_err(storage)?;
    let result = reserve_plan_handoff(
        &mut savepoint,
        store,
        work,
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
    work: &OwnedWork,
    dispatch: &Value,
    attempt_cost: f64,
    total_cost: f64,
    encryption: Option<&Encryption>,
) -> Result<(), InferenceError> {
    let lease = PlanningLease {
        work_id: work.work_id,
        attempt_id: Uuid::new_v4(),
        lease_token: Uuid::new_v4(),
    };
    let updated = sqlx::query(
        "UPDATE public.work SET status='PLAN',effort='high',dispatch_result=$3,cost=$4,
             attempt_count=attempt_count+1,lease_token=$5,
             lease_expires_at=clock_timestamp()+make_interval(secs=>$6::integer),
             data=(data-'_agent_run_identity'-'native_dispatch_wait') || jsonb_build_object('language',$3::jsonb#>'{decision,language}','organization',$3::jsonb#>'{decision,organization}'),
             next_attempt_at=NULL,last_error=NULL,
             updated_at=clock_timestamp(),revision=revision+1
         WHERE id=$1 AND lease_owner=$7 AND to_jsonb(attempt_count)=COALESCE(data->'native_dispatch_number','1'::jsonb)
           AND ((status='CREATE' AND lease_token=$2 AND lease_expires_at>clock_timestamp()) OR
              (status='DISPATCH' AND lease_token IS NULL AND data->'native_dispatch_wait'=to_jsonb($8::uuid)))
           AND NOT paused AND NOT cancel_requested
           AND deleted_at IS NULL",
    )
    .bind(work.work_id)
    .bind(work.lease_token)
    .bind(dispatch)
    .bind(total_cost)
    .bind(lease.lease_token)
    .bind(LEASE_SECONDS)
    .bind(NATIVE_OWNER)
    .bind(work.attempt_id)
    .execute(&mut **tx)
    .await
    .map_err(storage)?;
    if updated.rows_affected() != 1 {
        return Err(InferenceError::Forbidden);
    }
    if !work.deferred {
        close_attempt(tx, work, "SUCCESS", attempt_cost, None).await?;
    }
    let mut metadata = json!({"native_plan_workflow":true});
    if let Some(link) = work.chat_link()? {
        link.mark_attempt(&mut metadata);
    }
    sqlx::query(
        "INSERT INTO public.work_attempts
           (id,work_id,attempt_number,phase,status,worker_id,lease_token,data)
         SELECT $1,id,attempt_count,'PLAN','CLAIMED',$3,$4,$5 FROM public.work WHERE id=$2",
    )
    .bind(lease.attempt_id)
    .bind(work.work_id)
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
    work: &OwnedWork,
    attempt_cost: f64,
    total_cost: f64,
    dispatch: Option<&Value>,
    output: &Value,
    error: &str,
    lease_active: bool,
) -> Result<(), InferenceError> {
    let mut output = output.clone();
    crate::app::work::result_content::compact(tx, work.work_id, work.run()?.inference_id, &mut output)
        .await.map_err(storage)?;
    let updated = sqlx::query(
        "UPDATE public.work SET status='ERROR',dispatch_result=$3,cost=$4,execution_result=$8,
             last_error=$5,feedback=$5,lease_token=NULL,lease_expires_at=NULL,
             lease_owner=CASE WHEN $9 THEN lease_owner END,
             cancel_requested=false,next_attempt_at=NULL,consecutive_failures=0,
             data=(data-'_agent_run_identity'-'native_dispatch_wait') ||
               CASE WHEN status='DISPATCH' THEN jsonb_build_object('native_dispatch_handoff_failure',$10::uuid)
                    ELSE '{}'::jsonb END ||
               CASE WHEN status='DISPATCH' AND goal_id IS NOT NULL AND data ? 'native_goal_admission'
                    THEN jsonb_build_object('native_goal_terminal_after_dispatch',jsonb_build_object(
                         'attempt_id',$10::uuid,'status','error','finished_at',clock_timestamp()))
                    ELSE '{}'::jsonb END,
             updated_at=clock_timestamp(),revision=revision+1
         WHERE id=$1 AND lease_owner=$6 AND to_jsonb(attempt_count)=COALESCE(data->'native_dispatch_number','1'::jsonb)
           AND ((status='CREATE' AND lease_token=$2 AND (NOT $7::boolean OR lease_expires_at>clock_timestamp())) OR
              (status='DISPATCH' AND lease_token IS NULL AND data->'native_dispatch_wait'=to_jsonb($10::uuid)))
           AND NOT paused
           AND NOT cancel_requested AND deleted_at IS NULL",
    )
    .bind(work.work_id)
    .bind(work.lease_token)
    .bind(dispatch)
    .bind(total_cost)
    .bind(error)
    .bind(NATIVE_OWNER)
    .bind(lease_active)
    .bind(output)
    .bind(work.retains_owner())
    .bind(work.attempt_id)
    .execute(&mut **tx)
    .await
    .map_err(storage)?;
    if updated.rows_affected() != 1 {
        return Err(InferenceError::Forbidden);
    }
    if !work.deferred {
        close_attempt(tx, work, "ERROR", attempt_cost, Some(error)).await?;
    }
    publish_slot_release(tx, work.work_id).await
}

async fn handoff_dispatch(
    tx: &mut Tx<'_>,
    store: &InferenceStore,
    work: &OwnedWork,
    dispatch: &NativeDispatch,
    attempt_cost: f64,
    total_cost: f64,
    projected: &Value,
    target: catalog::Target,
) -> Result<(), InferenceError> {
    let language = projected["decision"]["language"].as_str().ok_or(InferenceError::Forbidden)?;
    let (effort, next, mut request) = if projected["decision"]["effort"] == "high" {
        let (next, request) = text_turn(
            &target,
            work.work_id,
            work.agent_id,
            total_cost,
            dispatch.executor.prompt.clone(),
            language,
        );
        (Effort::High, next, request)
    } else {
        // Keep the frozen standard model, request and inference identity.
        // The live target determines the driver for the execution phase.
        let mut next = NativeRun {
            inference_id: dispatch.executor_id,
            claim: dispatch.executor_claim.clone(),
            base_cost: total_cost,
            dispatch: None,
        };
        next.claim.driver = target.driver;
        let mut request = dispatch.executor.clone();
        if target.driver == WorkDriver::ClaudeEmbedded {
            request.parameters.temperature = None;
        }
        (Effort::Standard, next, request)
    };
    let claim = &next.claim;
    if effort == Effort::Standard && dispatch.decision_questions.is_some() {
        let previous_suffix = format!("\nWork language: {}", language_code(dispatch.language));
        let system = request.system_prompt.strip_suffix(&previous_suffix).ok_or(InferenceError::Forbidden)?;
        request.system_prompt = format!("{system}\nWork language: {language}");
    }
    super::context::append_execution(tx, claim, work.requester_user_id, &mut request,
        projected["decision"]["organization"] == "tracked", projected.get("related"))
        .await.map_err(storage)?;
    let chat_link = work.chat_link()?;
    if claim.work_id != work.work_id
        || claim.agent_id != work.agent_id
        || claim.attempt_id == work.attempt_id
        || claim.driver != target.driver
        || !claim.permits_step(&request, WorkStep::Execute)
        || projected["decision"]["effort"] != effort_code(effort)
    {
        return Err(InferenceError::Forbidden);
    }
    let updated = sqlx::query(
        "UPDATE public.work SET status='DISPATCH',effort=$6,dispatch_result=$3,cost=$4
            ,data=data||jsonb_build_object('organization',$3::jsonb#>'{decision,organization}')
         WHERE id=$1 AND lease_owner=$5 AND to_jsonb(attempt_count)=COALESCE(data->'native_dispatch_number','1'::jsonb)
           AND ((status='CREATE' AND lease_token=$2 AND lease_expires_at>clock_timestamp()) OR
              (status='DISPATCH' AND lease_token IS NULL AND data->'native_dispatch_wait'=to_jsonb($7::uuid)))
           AND NOT paused AND NOT cancel_requested
           AND deleted_at IS NULL",
    )
    .bind(work.work_id)
    .bind(work.lease_token)
    .bind(projected)
    .bind(total_cost)
    .bind(NATIVE_OWNER)
    .bind(effort_code(effort))
    .bind(work.attempt_id)
    .execute(&mut **tx)
    .await
    .map_err(storage)?;
    if updated.rows_affected() != 1 {
        return Err(InferenceError::Forbidden);
    }
    if !work.deferred {
        close_attempt(tx, work, "SUCCESS", attempt_cost, None).await?;
    }

    let lease = Uuid::new_v4();
    let mut identity = run_identity(claim, WorkStep::Execute);
    identity["execution_inference_id"] = json!(next.inference_id);
    identity["effort"] = json!(effort);
    let mut metadata = json!({"agent_run":identity,"base_cost":total_cost,"native_text":next});
    if let Some(link) = chat_link {
        link.mark_attempt(&mut metadata);
    }
    sqlx::query(
        "INSERT INTO public.work_attempts
         (id,work_id,attempt_number,phase,status,worker_id,lease_token,data)
         SELECT $1,id,attempt_count+1,'DISPATCH','CLAIMED',$3,$4,$5 FROM public.work WHERE id=$2",
    )
    .bind(claim.attempt_id)
    .bind(work.work_id)
    .bind(NATIVE_OWNER)
    .bind(lease)
    .bind(metadata)
    .execute(&mut **tx)
    .await
    .map_err(storage)?;
    let updated = sqlx::query(
        "UPDATE public.work SET status='EXEC',attempt_count=attempt_count+1,lease_token=$3,
             lease_expires_at=clock_timestamp()+make_interval(secs=>$4::integer),
             data=(data-'native_dispatch_wait') || jsonb_build_object('_agent_run_identity',$5::jsonb,'language',$8::text),
             next_attempt_at=NULL,last_error=NULL,
             updated_at=clock_timestamp(),revision=revision+1
         WHERE id=$1 AND status='DISPATCH' AND lease_owner=$6
           AND ((lease_token=$2 AND lease_expires_at>clock_timestamp()) OR
              (lease_token IS NULL AND data->'native_dispatch_wait'=to_jsonb($7::uuid)))",
    )
    .bind(work.work_id)
    .bind(work.lease_token)
    .bind(lease)
    .bind(LEASE_SECONDS)
    .bind(identity)
    .bind(NATIVE_OWNER)
    .bind(work.attempt_id)
    .bind(language)
    .execute(&mut **tx)
    .await
    .map_err(storage)?;
    if updated.rows_affected() != 1 {
        return Err(InferenceError::Forbidden);
    }
    execution::reserve_operation(store, tx, next.inference_id, &request, claim, lease).await?;
    Ok(())
}

async fn complete(
    tx: &mut Tx<'_>,
    work: &OwnedWork,
    run: &NativeRun,
    result: &AIResult,
    acknowledged_before_expiry: bool,
) -> Result<(), InferenceError> {
    let total_cost = run.base_cost + result.cost;
    if !total_cost.is_finite() || result.cost < 0.0 {
        return Err(InferenceError::Storage);
    }
    let error = (!result.success).then(|| failure_message(result, work.lease_token));
    let feedback = error.as_deref().or_else(|| {
        let response = result.result.trim();
        (!response.is_empty()).then_some(response)
    });
    let status = if result.success { "SUCCESS" } else { "ERROR" };
    let (mut projection, blocker) = completion_projection(
        result,
        error.as_deref(),
        work.has_mutations,
        work.work_plan.as_ref(),
    )?;
    if work.resumed_execution {
        // A continuation keeps its run. A manual retry after failure creates
        // a new one. Earlier Work costs remain on their original attempts.
        let calls = sqlx::query_scalar::<_, Uuid>(
            "SELECT c.id FROM public.llm_calls c
             JOIN public.work_attempts a ON a.id=c.work_attempt_id AND a.work_id=c.work_id
             WHERE c.work_id=$1 AND c.agent_id=$2 AND c.agent_run_id=$3 AND c.purpose='agent.exec'
               AND a.worker_id=$4 AND a.data#>'{native_text,claim,run_id}'=to_jsonb(c.agent_run_id)",
        )
        .bind(work.work_id)
        .bind(work.agent_id)
        .bind(run.claim.run_id)
        .bind(NATIVE_OWNER)
        .fetch_all(&mut **tx)
        .await
        .map_err(storage)?;
        crate::app::llm::store::account_run_calls(tx, &calls, &mut projection)
            .await
            .map_err(storage)?;
    }
    let mut outcome = json!({});
    if let Some(reason) = blocker {
        outcome["objective_blocker"] = json!(reason);
    }
    if let Some(fallback) = work.model_fallback_used {
        let metadata = &mut projection["metadata"];
        metadata["model_id"] = json!(run.claim.model_id);
        metadata["model_code"] = json!(run.claim.model_code);
        metadata["model_fallback_used"] = json!(fallback);
    }
    let compact = crate::app::work::result_content::compact(
        tx, work.work_id, run.inference_id, &mut projection,
    ).await.map_err(storage)?;
    let feedback = feedback.map(|text| if compact {
        crate::app::work::result_content::preview(text)
    } else {
        text.to_owned()
    });
    let updated = sqlx::query(
        "UPDATE public.work SET status=$3::workstatus,execution_result=$4,cost=$5,feedback=$6,
             last_error=$7,lease_token=NULL,lease_expires_at=NULL,
             lease_owner=CASE WHEN $10 THEN lease_owner END,
             cancel_requested=false,next_attempt_at=NULL,consecutive_failures=0,
             data=(data-'_agent_run_identity'-'objective_blocker')||$11::jsonb,updated_at=clock_timestamp(),revision=revision+1
         WHERE id=$1 AND lease_token=$2 AND lease_owner=$8 AND status='EXEC'
           AND ($9::boolean OR lease_expires_at>clock_timestamp()) AND NOT paused AND NOT cancel_requested
           AND deleted_at IS NULL",
    )
    .bind(work.work_id)
    .bind(work.lease_token)
    .bind(status)
    .bind(projection)
    .bind(total_cost)
    .bind(feedback)
    .bind(error.as_deref())
    .bind(NATIVE_OWNER)
    .bind(acknowledged_before_expiry)
    .bind(work.retains_owner())
    .bind(outcome)
    .execute(&mut **tx)
    .await
    .map_err(storage)?;
    if updated.rows_affected() != 1 {
        return Err(InferenceError::Forbidden);
    }
    close_attempt(tx, work, status, result.cost, error.as_deref()).await?;
    publish_slot_release(tx, work.work_id).await?;
    if result.success {
        mark_work_recovered(tx, work.work_id, run.claim.run_id, run.claim.agent_id).await;
    } else if is_incident_failure(result) {
        let claim = &run.claim;
        AgentRunFailure {
            run_id: claim.run_id,
            agent_id: claim.agent_id,
            origin: RunOrigin::Work {
                work_id: work.work_id,
                attempt_id: work.attempt_id,
            },
            driver_code: claim.driver.code(),
            model_code: &claim.model_code,
            request_limit: claim.request_limit,
            completed_at: Utc::now(),
            error: result.metadata.get("error").and_then(Value::as_str),
            error_type: result.metadata.get("error_type").and_then(Value::as_str),
            lease: work.lease_token,
            private_inputs: &[&result.prompt, &result.system_prompt],
        }
        .capture(tx)
        .await;
    }
    Ok(())
}

/// Only an accepted failed EXEC result is diagnostic evidence. The inference
/// store overwrites this status when sealing the attempt. Local control and
/// authorization outcomes are not provider/agent failures.
fn is_incident_failure(result: &AIResult) -> bool {
    if result.success
        || !crate::app::incident::reportable(&result.metadata)
        || result
            .metadata
            .get("inference_status")
            .and_then(Value::as_str)
            != Some("failed")
    {
        return false;
    }
    !["waiting_for_authorization", "waiting_for_children"]
        .into_iter()
        .any(|key| result.metadata.get(key).and_then(Value::as_bool) == Some(true))
        && !result
            .metadata
            .get("error")
            .and_then(Value::as_str)
            .is_some_and(|message| {
                [
                    InferenceError::Forbidden,
                    InferenceError::ConnectionDenied,
                    InferenceError::Cancelled,
                ]
                .iter()
                .any(|outcome| message == outcome.to_string())
            })
}

async fn close_revoked(
    tx: &mut Tx<'_>,
    work: &OwnedWork,
    stopped: bool,
    dispatch: Option<(Option<Value>, f64, f64)>,
) -> Result<(), InferenceError> {
    // User cancellation may have already written the authoritative Work outcome.
    // Preserve it while closing the exact native attempt and releasing capacity.
    let error = if stopped {
        work.error
            .as_deref()
            .unwrap_or("Native Work execution was cancelled.")
    } else {
        "Native Work execution lease expired."
    };
    let terminal = matches!(work.status.as_str(), "SUCCESS" | "ERROR");
    let next_status = if terminal || work.deleted {
        work.status.as_str()
    } else {
        "ERROR"
    };
    let updated = sqlx::query(
        "UPDATE public.work SET status=$3::workstatus,
             last_error=CASE WHEN status NOT IN ('SUCCESS','ERROR') AND $3='ERROR' THEN COALESCE(last_error,$4) ELSE last_error END,
             feedback=CASE WHEN status NOT IN ('SUCCESS','ERROR') AND $3='ERROR' THEN COALESCE(feedback,$4) ELSE feedback END,
             dispatch_result=COALESCE(dispatch_result,$6),
             cost=COALESCE($7,cost),
             lease_token=NULL,lease_expires_at=NULL,cancel_requested=false,
             lease_owner=CASE WHEN $8 THEN lease_owner END,
             data=data-'_agent_run_identity',updated_at=clock_timestamp(),revision=revision+1
         WHERE id=$1 AND lease_token=$2 AND lease_owner=$5",
    )
    .bind(work.work_id)
    .bind(work.lease_token)
    .bind(next_status)
    .bind(error)
    .bind(NATIVE_OWNER)
    .bind(dispatch.as_ref().and_then(|(result, _, _)| result.as_ref()))
    .bind(dispatch.as_ref().map(|(_, _, cost)| *cost))
    .bind(work.retains_owner())
    .execute(&mut **tx)
    .await
    .map_err(storage)?;
    if updated.rows_affected() != 1 {
        return Err(InferenceError::Forbidden);
    }
    close_attempt(
        tx,
        work,
        if stopped { "CANCELLED" } else { "ERROR" },
        dispatch.as_ref().map_or(0.0, |(_, cost, _)| *cost),
        Some(error),
    )
    .await?;
    publish_slot_release(tx, work.work_id).await
}

// The global capacity slot becomes available at commit. A phase handoff
// replaces the lease and must not advertise free capacity.
async fn publish_slot_release(tx: &mut Tx<'_>, id: Uuid) -> Result<(), InferenceError> {
    crate::app::work::control::publish_with_wake(tx, id, "task.update", "chat_work.wake")
        .await
        .map_err(storage)
}

async fn close_attempt(
    tx: &mut Tx<'_>,
    work: &OwnedWork,
    status: &str,
    cost: f64,
    error: Option<&str>,
) -> Result<(), InferenceError> {
    let updated = sqlx::query(
        "UPDATE public.work_attempts SET status=$4,finished_at=clock_timestamp(),
             cost=$5,error=$6,retryable=false
         WHERE work_id=$1 AND id=$2 AND lease_token=$3 AND worker_id=$7
           AND status='CLAIMED' AND finished_at IS NULL",
    )
    .bind(work.work_id)
    .bind(work.attempt_id)
    .bind(work.lease_token)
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
    if matches!(status,"ERROR"|"CANCELLED") {
        crate::app::mcp::native::invalidate_work(tx, work.work_id).await?;
    }
    Ok(())
}

/// The owner writing the Work and the planner checking a settled leaf must
/// agree on the durable effects, including when a later model turn fails.
pub(in crate::app::work) fn completion_projection(
    result: &AIResult,
    error: Option<&str>,
    has_mutations: bool,
    work_plan: Option<&Value>,
) -> Result<(Value, Option<String>), InferenceError> {
    let mut projection = execution_result(result, error)?;
    if !result.success && has_mutations {
        projection["failure"]["effects"] = json!("possible");
    }
    if result.success
        && let Some((reason, keys)) = crate::app::work::progress::blockers(work_plan)
    {
        projection["metadata"]["blocked_milestones"] = json!(keys);
        return Ok((projection, Some(reason)));
    }
    Ok((projection, None))
}

pub(in crate::app::work) fn execution_result(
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

pub(in crate::app::work) fn failure_message(result: &AIResult, lease: Uuid) -> String {
    let error = result
        .metadata
        .get("error")
        .and_then(Value::as_str)
        .unwrap_or("Native Work execution failed.");
    AgentRunFailure::public_message(error, lease, &[&result.prompt, &result.system_prompt])
        .chars()
        .take(4000)
        .collect()
}

fn storage(_error: impl std::fmt::Display) -> InferenceError {
    InferenceError::Storage
}

#[cfg(test)]
mod tests {
    mod incident;

    use super::*;
    use crate::{
        app::{
            harness::{
                contracts::{AIMessage, ModelParameters, Output},
            },
            dispatch::{
                DispatchSelection, DriverPolicy, Language, WorkConstraints, work_dispatch,
            },
            work::{
                inference::WorkClaim,
                native_text::{persist_dispatch_attempt, seed_legacy_claim},
            },
        },
        core::{database, settings::Settings},
    };

    fn dispatch_fixture(agent_id: i32) -> (NativeRun, InferenceRequest) {
        let DispatchSelection::Infer(choices) = work_dispatch(
            DriverPolicy::for_driver(Some("internal")).unwrap(),
            WorkConstraints {
                current_message: "Inspect this synthetic draft.",
                language: "fr",
                ..Default::default()
            },
        )
        .unwrap() else {
            panic!("automatic Work must offer more than one dispatch choice");
        };
        let claim = WorkClaim {
            work_id: Uuid::new_v4(),
            attempt_id: Uuid::new_v4(),
            run_id: Uuid::new_v4(),
            agent_id,
            model_id: 41,
            model_code: "synthetic-executor".into(),
            reasoning_effort: None,
            executor_profile_effort: Some("standard".into()),
            request_limit: Some(5),
            driver: WorkDriver::Internal,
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
        let current = WorkClaim {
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
                hints: Default::default(),
                contact_infos: Vec::new(),
                targets: None,
                choices: choices.choices().to_vec(),
                executor,
                private_executor: true,
                executor_claim: claim,
                executor_id: Uuid::new_v4(),
                language: Language::Fr,
                decision_questions: None,
            }),
        };
        (run, request)
    }

    #[test]
    fn work_dispatch_handoff_only_accepts_a_live_permitted_execution() {
        let (run, request) = dispatch_fixture(17);
        let lease = Uuid::new_v4();
        let mut result = AIResult::new(&request);
        result.cost = 0.125;
        let dispatch = run.dispatch.as_ref().unwrap();
        for (route, effort, organization, questions, allowed) in [
            ("EXEC", "standard", "direct", json!([]), true),
            ("PLAN", "high", "direct", json!([]), false),
            ("EXEC", "high", "direct", json!([]), true),
            ("EXEC", "standard", "tracked", json!([]), true),
            ("EXEC", "standard", "clarify", json!(["What scope?"]), false),
            ("EXEC", "standard", "direct", json!(["What scope?"]), false),
        ] {
            result.structured_output = Some(json!({
                "route":route, "effort":effort, "organization":organization,
                "language":"en", "clarification_questions":questions,
            }));
            let (projection, error) =
                dispatch_projection(&run, dispatch, &result, lease, None, false);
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
            dispatch_projection(
                &run,
                dispatch,
                &result,
                lease,
                Some(DISPATCH_EXPIRED),
                false
            )
            .1
            .as_deref(),
            Some(DISPATCH_EXPIRED)
        );
        result.fail(InferenceError::Provider(
            "Synthetic decision provider failed.",
        ));
        let (projection, error) = dispatch_projection(&run, dispatch, &result, lease, None, false);
        assert!(projection.is_none());
        assert_eq!(
            error.as_deref(),
            Some("Synthetic decision provider failed.")
        );
        result.metadata.insert(
            "error".into(),
            json!(format!(
                "Refused. token='synthetic-decision' {} {}",
                request.prompt,
                lease.simple()
            )),
        );
        let (_, error) = dispatch_projection(&run, dispatch, &result, lease, None, false);
        let safe = error.unwrap();
        assert!(safe.contains("[REDACTED]"));
        assert!(!safe.contains("synthetic-decision"));
        assert!(!safe.contains(&request.prompt));
        assert!(!safe.contains(&lease.simple().to_string()));
    }

    #[tokio::test]
    #[ignore = "requires the synchronized disposable Rust integration database"]
    async fn postgres_work_native_recovers_durable_results_and_preserves_cancellation()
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
        .bind(format!("native-work-runtime-{key}@example.invalid"))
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
        .bind(format!("work-rt-{key}"))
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
        let (stopped_running, old_lease, stopped_request) =
            seed_turn(&mut tx, &store, user, agent).await?;
        let (dispatched, dispatch_request) = seed_dispatch(&mut tx, &store, user, agent).await?;
        tx.commit().await?;

        // A fresh worker reconstructs ownership from committed rows,
        // without any prior listener, process-local state or session.
        let candidates = active::owned_work_items(&pool).await?;
        let owner = candidates.iter()
            .find(|row| row.id == completed.claim.work_id)
            .expect("committed attempt is recoverable");
        assert_eq!(owner.lease, completed_lease);
        let mut observed = active::Active::default();
        assert!(observed.ready(&pool, owner));
        assert!(!observed.ready(&pool, owner));
        let held = candidates.iter()
            .find(|row| row.id == cancelled.claim.work_id)
            .expect("queued reservation");
        assert!(observed.ready(&pool, held));
        observed.needs_slot(owner.id);
        observed.needs_slot(held.id);
        // A legacy writer can update one generation without a notice.
        // The quiet peer must stay asleep until its own control or deadline.
        sqlx::query("UPDATE public.work SET revision=revision+1 WHERE id=$1")
            .bind(held.id)
            .execute(&pool)
            .await?;
        let refreshed = active::owned_work_items(&pool).await?;
        observed.retain(&refreshed);
        let ready: Vec<_> = refreshed.iter()
            .filter(|row| row.id == owner.id || row.id == held.id)
            .filter(|row| observed.ready(&pool, row))
            .map(|row| row.id)
            .collect();
        assert_eq!(ready, vec![held.id]);
        observed.needs_slot(held.id);
        let queue = active::waiting(&pool, true, &[], &[], false).await?;
        assert!(!queue.deferred.contains(&owner.id));
        assert!(!queue.remote.contains(&owner.id));
        let renewal: DateTime<Utc> = sqlx::query_scalar(
            "SELECT lease_expires_at - interval '15 seconds' FROM public.work WHERE id=$1",
        )
        .bind(owner.id)
        .fetch_one(&pool)
        .await?;
        assert!(queue.deadline.is_some_and(|due| due <= renewal));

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
            "UPDATE public.work SET lease_expires_at=clock_timestamp()-interval '1 second'
             WHERE id=ANY($1)",
        )
        .bind(&[completed.claim.work_id, late.claim.work_id][..])
        .execute(&pool)
        .await?;
        sqlx::query(
            "UPDATE public.work SET lease_expires_at=(
               SELECT completed_at FROM public.llm_inference_attempts WHERE inference_id=$2
             ) WHERE id=$1",
        )
        .bind(unacknowledged.claim.work_id)
        .bind(unacknowledged.inference_id)
        .execute(&pool)
        .await?;
        let claim = store.claim(late.inference_id).await?.expect("queued turn");
        let mut late_result = AIResult::new(&late_request);
        late_result.result = "Late synthetic answer".into();
        store.finish(&claim.lease, &late_result, false).await?;
        sqlx::query(
            "UPDATE public.work SET status='ERROR',cancel_requested=true,
                 last_error='Synthetic operator stop',feedback='Synthetic operator stop' WHERE id=$1",
        )
        .bind(cancelled.claim.work_id)
        .execute(&pool)
        .await?;
        // Neither the silent lease expiry nor cancellation increments the
        // revision. Both still preempt a wait for a transport slot.
        let urgent = active::owned_work_items(&pool).await?;
        for id in [owner.id, held.id] {
            let current = urgent.iter().find(|row| row.id == id).expect("live owner");
            assert!(current.urgent && observed.ready(&pool, current));
            observed.needs_slot(id);
        }
        let running = store
            .claim(stopped_running.inference_id)
            .await?
            .expect("queued Work selected before emergency termination");
        let mut tx = pool.begin().await?;
        for id in [detached.claim.work_id, stopped_running.claim.work_id] {
            assert!(
                crate::app::work::native_control::force_terminate(
                    &mut tx,
                    crate::app::work::native_read::Scope {
                        user,
                        global: false,
                    },
                    id,
                    "Synthetic force termination",
                )
                .await
                .expect("durable stop of a queued or running embedded Claude request")
                .is_some()
            );
        }
        tx.commit().await?;
        let mut late_provider_result = AIResult::new(&stopped_request);
        late_provider_result.result = "Must not become the Work result".into();
        store
            .finish(&running.lease, &late_provider_result, false)
            .await?;
        let mut tx = pool.begin().await?;
        assert!(matches!(
            execution::record_outcome(&store, &mut tx, stopped_running.inference_id, old_lease)
                .await,
            Err(InferenceError::Forbidden)
        ));
        tx.rollback().await?;
        let stopped: (String, bool, Option<String>) = sqlx::query_as(
            "SELECT status::text, execution_result IS NULL, last_error FROM public.work WHERE id=$1",
        )
        .bind(stopped_running.claim.work_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(
            stopped,
            (
                "ERROR".into(),
                true,
                Some("Synthetic force termination".into())
            )
        );
        for run in [&completed, &cancelled, &unacknowledged, &late] {
            // Two workers can rediscover the same attempt after a restart.
            let recover = || reconcile(&pool, &store, run.claim.work_id, false, None);
            let resolutions = tokio::time::timeout(std::time::Duration::from_secs(10), async {
                tokio::try_join!(recover(), recover())
            })
            .await??;
            assert!(matches!(
                resolutions,
                (Resolution::Closed, Resolution::Retry) | (Resolution::Retry, Resolution::Closed)
            ));
        }
        finish_closed_attempts(&pool, &store).await?;

        let (status, revision, cost, result, owner): (String, i32, f64, Value, Option<String>) =
            sqlx::query_as(
                "SELECT status::text,revision,cost,execution_result,lease_owner
                 FROM public.work WHERE id=$1",
            )
            .bind(completed.claim.work_id)
            .fetch_one(&pool)
            .await?;
        assert_eq!(status, "SUCCESS");
        assert_eq!(cost, 0.375);
        assert_eq!(result["schema_version"], "galaris.execution-result/v2");
        assert_eq!(result["result"], "Synthetic answer");
        assert!(owner.is_none());
        let (attempt_status, attempt_cost): (String, f64) =
            sqlx::query_as("SELECT status,cost FROM public.work_attempts WHERE id=$1")
                .bind(completed.claim.attempt_id)
                .fetch_one(&pool)
                .await?;
        assert_eq!(attempt_status, "SUCCESS");
        assert_eq!(attempt_cost, 0.125);
        assert!(matches!(
            reconcile(&pool, &store, completed.claim.work_id, false, None).await?,
            Resolution::Retry
        ));
        let revision_after_replay: i32 =
            sqlx::query_scalar("SELECT revision FROM public.work WHERE id=$1")
                .bind(completed.claim.work_id)
                .fetch_one(&pool)
                .await?;
        assert_eq!(revision, revision_after_replay);
        let (status, feedback, attempt_status, owner): (String, String, String, Option<String>) =
            sqlx::query_as(
                "SELECT t.status::text,t.feedback,a.status,t.lease_owner FROM public.work t
                 JOIN public.work_attempts a ON a.work_id=t.id WHERE t.id=$1",
            )
            .bind(cancelled.claim.work_id)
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
             FROM public.work t JOIN public.work_attempts a ON a.work_id=t.id
             WHERE t.id=$1 AND a.id=$2",
        )
        .bind(unacknowledged.claim.work_id)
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
            sqlx::query_as("SELECT status::text,execution_result FROM public.work WHERE id=$1")
                .bind(late.claim.work_id)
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
        sqlx::query("UPDATE public.work SET lease_expires_at=clock_timestamp() WHERE id=$1")
            .bind(dispatched.claim.work_id)
            .execute(&pool)
            .await?;
        assert!(matches!(
            reconcile(&pool, &store, dispatched.claim.work_id, false, None).await?,
            Resolution::Closed
        ));
        let projection: (String, Value, Value, f64, bool, i32, String) = sqlx::query_as(
            "SELECT status::text,dispatch_result,execution_result,cost,lease_token IS NULL,
                    attempt_count,last_error FROM public.work WHERE id=$1",
        )
        .bind(dispatched.claim.work_id)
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
        let remaining = active::owned_work_items(&pool).await?;
        let retired = [
            detached.claim.work_id,
            completed.claim.work_id,
            stopped_running.claim.work_id,
        ];
        assert!(!remaining.iter().any(|row| retired.contains(&row.id)));
        observed.retain(&remaining);
        // A late control for a silently retired Work must not wake the queue.
        use futures_util::FutureExt;
        let crate::core::websocket::Wakeup::Observer(notify, _) =
            crate::app::work::control_wakeup()
        else {
            unreachable!()
        };
        notify(&pool, Some(("task.update", &json!({"id":held.id}))));
        assert!(observed.changed().now_or_never().is_none());
        let calls: i64 =
            sqlx::query_scalar("SELECT count(*) FROM public.llm_calls WHERE work_id=ANY($1)")
                .bind(
                    &[
                        completed.claim.work_id,
                        cancelled.claim.work_id,
                        unacknowledged.claim.work_id,
                        late.claim.work_id,
                        detached.claim.work_id,
                        dispatched.claim.work_id,
                    ][..],
                )
                .fetch_one(&pool)
                .await?;
        assert_eq!(calls, 0);
        pending_transports(&pool, user, agent).await?;
        parked_approval(&pool, user, agent).await?;
        Ok(())
    }

    async fn parked_approval(pool: &PgPool, user: i32, agent: i32) -> Result<(), sqlx::Error> {
        let request = Uuid::new_v4();
        sqlx::query(
            "WITH parked AS (
                INSERT INTO public.work
                    (id,label,status,paused,ai,cost,agent_id,requester_user_id,lease_owner,data)
                VALUES ($1,'Synthetic parked tool','DISPATCH',true,false,0,$2,$3,$4,
                        jsonb_build_object('native_retry','{}'::jsonb,
                                           'pause_reasons',jsonb_build_array('approval'::text),
                                           'authorization_requests',jsonb_build_array($5::uuid)))
                RETURNING id
             )
             INSERT INTO public.service_action_authorizations
                 (id,operation_key,agent_id,approver_user_id,source,capability_kind,
                  capability_name,runtime,context_key,fingerprint,configuration_fingerprint,
                  policy_source,mode,policy_version,preview,status,expires_at)
             SELECT $5,$5::uuid::text,$2,$3,'mcp','tool','file_create','internal','work:'||id::text,
                    'synthetic','synthetic','software','ask',0,'Synthetic pending tool',
                    'pending',statement_timestamp()+interval '1 hour' FROM parked",
        )
        .bind(Uuid::new_v4())
        .bind(agent)
        .bind(user)
        .bind(NATIVE_OWNER)
        .bind(request)
        .execute(pool)
        .await?;

        // Restart checks all grants. Unrelated Work traffic leaves the
        // unanswered request asleep, but expiry or a committed answer wakes it.
        assert!(active::waiting(pool, true, &[], &[], true).await?.approvals);
        assert!(!active::waiting(pool, true, &[], &[], false).await?.approvals);
        for (status, seconds) in [("pending", -1_i32), ("approved", 60)] {
            sqlx::query("UPDATE public.service_action_authorizations SET status=$2,
                         expires_at=statement_timestamp()+make_interval(secs=>$3) WHERE id=$1")
                .bind(request)
                .bind(status)
                .bind(f64::from(seconds))
                .execute(pool)
                .await?;
            assert!(active::waiting(pool, true, &[], &[], false).await?.approvals);
        }
        Ok(())
    }

    async fn pending_transports(
        pool: &PgPool,
        user: i32,
        agent: i32,
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Eight sends are in progress. Both admitted reservations behind
        // them reach their renewal deadline before any slot becomes free.
        const IN_FLIGHT: usize = 8;
        let mut ids = (0..IN_FLIGHT + 2)
            .map(|_| Uuid::new_v4())
            .collect::<Vec<_>>();
        sqlx::query(
            "WITH jobs AS (
               INSERT INTO public.work
                   (id,label,status,ai,cost,agent_id,requester_user_id,attempt_count,lease_owner,
                    lease_token,lease_expires_at)
               SELECT id,'Synthetic pending transport','EXEC',false,0,$2,$3,2,$4,
                      gen_random_uuid(),clock_timestamp()+interval '15 seconds'
               FROM unnest($1::uuid[]) AS id RETURNING id,lease_token
             )
             INSERT INTO public.work_attempts
                 (id,work_id,attempt_number,phase,status,worker_id,lease_token,data)
             SELECT gen_random_uuid(),id,2,'DISPATCH','CLAIMED',$4,lease_token,
                    jsonb_build_object('native_external','{}'::jsonb) ||
                    CASE WHEN id=ANY($5::uuid[]) THEN jsonb_build_object('external_sent',true)
                         ELSE '{}'::jsonb END FROM jobs",
        )
        .bind(&ids)
        .bind(agent)
        .bind(user)
        .bind(NATIVE_OWNER)
        .bind(&ids[..IN_FLIGHT])
        .execute(pool)
        .await?;
        let pending = active::owned_work_items(pool).await?.into_iter()
            .filter(|row| ids.contains(&row.id))
            .collect::<Vec<_>>();
        assert_eq!(pending.len(), 2);
        assert!(pending.iter().all(|row| row.external && row.urgent && !row.retired));
        let mut reader = pool.begin().await?;
        sqlx::query("SELECT id FROM public.work WHERE id=$1 FOR SHARE")
            .bind(pending[0].id).execute(&mut *reader).await?;
        assert_eq!(tokio::time::timeout(
            Duration::from_secs(3), active::renew_pending(pool, &pending),
        ).await??, 1);
        reader.rollback().await?;
        // Competing schedulers cannot repeat a heartbeat or alter the durable send fence.
        let (first, second) = tokio::try_join!(
            active::renew_pending(pool, &pending),
            active::renew_pending(pool, &pending),
        )?;
        assert_eq!(first + second, 1);
        let renewed = sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM public.work w JOIN public.work_attempts a ON a.work_id=w.id
             WHERE w.id=ANY($1) AND w.lease_expires_at>clock_timestamp()+interval '20 seconds'
               AND NOT a.data ? 'external_sent' AND a.lease_token=w.lease_token",
        ).bind(&ids).fetch_one(pool).await?;
        assert_eq!(renewed, 2);
        // A stale discovery must not extend an expired lease or take over
        // the heartbeat of another worker that has committed its send.
        sqlx::query(
            "UPDATE public.work SET lease_expires_at=clock_timestamp()+
             CASE WHEN id=$1 THEN interval '-1 second' ELSE interval '10 seconds' END
             WHERE id IN ($1,$2)",
        ).bind(pending[0].id).bind(pending[1].id).execute(pool).await?;
        sqlx::query("UPDATE public.work_attempts SET data=data||jsonb_build_object('external_sent',true)
                     WHERE work_id=$1").bind(pending[1].id).execute(pool).await?;
        assert_eq!(active::renew_pending(pool, &pending).await?, 0);

        // Process waits release their execution slot while retaining the
        // parent lease. Live parents must never hide an expired transport.
        let parked: Vec<Uuid> = sqlx::query_scalar(
            "WITH parents AS (
               INSERT INTO public.work
                   (id,label,status,ai,cost,agent_id,requester_user_id,attempt_count,
                    lease_owner,lease_token,lease_expires_at)
               SELECT gen_random_uuid(),'Synthetic process wait','EXEC',false,0,$1,$2,1,
                      $3,gen_random_uuid(),clock_timestamp()+interval '10 minutes'
               FROM generate_series(1,101) RETURNING id,lease_token
             )
             INSERT INTO public.work_attempts
                 (id,work_id,attempt_number,phase,status,worker_id,lease_token,data)
             SELECT gen_random_uuid(),id,1,'EXEC','CLAIMED',$3,lease_token,
                    jsonb_build_object('native_text',jsonb_build_object('inference_id',gen_random_uuid()),
                                       'native_process_wait',gen_random_uuid())
             FROM parents RETURNING work_id",
        )
        .bind(agent)
        .bind(user)
        .bind(NATIVE_OWNER)
        .fetch_all(pool)
        .await?;
        let snapshot = active::owned_work_items(pool).await?;
        assert_eq!(snapshot.iter().filter(|row| parked.contains(&row.id)).count(), 101);
        assert!(snapshot.iter().any(|row| row.id == pending[0].id
            && row.lease == pending[0].lease && row.expired && row.retired && row.urgent));
        ids.extend(parked);
        sqlx::query("DELETE FROM public.work_attempts WHERE work_id=ANY($1)")
            .bind(&ids).execute(pool).await?;
        sqlx::query("DELETE FROM public.work WHERE id=ANY($1)").bind(&ids).execute(pool).await?;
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
            "INSERT INTO public.work (id,label,ai,cost,agent_id,requester_user_id,lease_owner)
             VALUES ($1,'Synthetic Work dispatch',false,$4,$2,$3,$5)",
        )
        .bind(run.claim.work_id)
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
        execution::submit_dispatch_in(store, tx, run.inference_id, &request, &run.claim, lease,
            &run.dispatch.as_ref().unwrap().executor, None)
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
            claim: WorkClaim {
                work_id: Uuid::new_v4(),
                attempt_id: Uuid::new_v4(),
                run_id: Uuid::new_v4(),
                agent_id: agent,
                model_id: 17,
                model_code: "synthetic-anthropic".into(),
                reasoning_effort: None,
                executor_profile_effort: Some("standard".into()),
                request_limit: Some(5),
                driver: WorkDriver::ClaudeEmbedded,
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
            "INSERT INTO public.work (id,label,ai,cost,agent_id,requester_user_id)
             VALUES ($1,'Synthetic Work',false,$4,$2,$3)",
        )
        .bind(run.claim.work_id)
        .bind(agent)
        .bind(user)
        .bind(run.base_cost)
        .execute(&mut **tx)
        .await?;
        seed_legacy_claim(tx, &run, lease, user)
            .await
            .expect("synthetic Work lease");
        execution::reserve_operation(store, tx, run.inference_id, &request, &run.claim, lease)
            .await?;
        Ok((run, lease, request))
    }
}
