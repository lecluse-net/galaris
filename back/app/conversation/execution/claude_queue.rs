use std::{collections::HashMap, sync::Arc, time::Duration};

use tokio::{task::JoinSet, time::MissedTickBehavior};
use tokio_util::sync::CancellationToken;

use crate::app::harness::claude_execution::ClaudeExecution;

use super::{
    DeepClaim, DeepDriver, Encryption, InferenceError, InferenceRequest, InferenceStore,
    LEASE_SECONDS, OriginClaim, PgPool, Postgres, Projection, Transaction, Uuid, claude,
    decode_claim, enqueue, project_terminal, store_error,
};

pub(super) mod resume;

pub(super) const WORKER: &str = "native-claude-deep";
pub(super) const RESUME_WORKER: &str = "native-claude-deep-resume";
const WORKERS: &[&str] = &[WORKER, RESUME_WORKER];
const WORKER_INTERVAL: Duration = Duration::from_secs(1);
const MAX_ACTIVE: usize = 16;

/// Keep the Deep lease binding and manual inference reservation in the input transaction.
pub(crate) async fn enqueue_claude_deep(
    transaction: &mut Transaction<'_, Postgres>,
    store: &InferenceStore,
    claim: DeepClaim,
    request: &InferenceRequest,
    encryption: &Encryption,
) -> Result<Uuid, InferenceError> {
    if claim.driver != DeepDriver::ClaudeEmbedded {
        return Err(InferenceError::Forbidden);
    }
    if !is_native_session(transaction, claim.session_id).await? {
        return Err(InferenceError::Forbidden);
    }
    enqueue(
        transaction,
        store,
        OriginClaim::Deep(claim),
        request,
        Some(encryption),
        Some(WORKER),
    )
    .await
}

pub(super) async fn is_native_session(
    transaction: &mut Transaction<'_, Postgres>,
    session_id: Uuid,
) -> Result<bool, InferenceError> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM public.deep_sessions WHERE id=$1 AND closed_at IS NULL
            AND target#>'{metadata,rust_native_text}'='true'::jsonb)",
    )
    .bind(session_id)
    .fetch_one(&mut **transaction)
    .await
    .map_err(|_| InferenceError::Storage)
}

pub(crate) async fn serve_claude_deep(
    pool: PgPool,
    encryption: Arc<Encryption>,
    shutdown: CancellationToken,
) {
    let executor = ClaudeExecution::configured(pool.clone(), encryption.clone());
    serve(pool, encryption, Arc::new(executor), shutdown).await;
}

pub(super) async fn serve(
    pool: PgPool,
    encryption: Arc<Encryption>,
    executor: Arc<ClaudeExecution>,
    shutdown: CancellationToken,
) {
    tokio::join!(
        run_queue(&pool, &encryption, &executor, &shutdown),
        resume::serve(&pool, &encryption, &shutdown),
    );
}

async fn run_queue(
    pool: &PgPool,
    encryption: &Arc<Encryption>,
    executor: &Arc<ClaudeExecution>,
    shutdown: &CancellationToken,
) {
    let store = InferenceStore::new(pool.clone());
    let mut active = JoinSet::new();
    let mut scheduled = HashMap::new();
    let mut clock = tokio::time::interval(WORKER_INTERVAL);
    clock.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            biased;
            _ = shutdown.cancelled() => break,
            joined = active.join_next_with_id(), if !active.is_empty() => {
                match joined {
                    Some(Ok((work, ()))) => { scheduled.remove(&work); }
                    Some(Err(error)) => {
                        scheduled.remove(&error.id());
                        tracing::error!("A Deep Claude worker stopped unexpectedly");
                    }
                    None => {}
                }
            }
            _ = clock.tick() => {
                let ready = sqlx::query_scalar::<_, bool>(
                    "SELECT to_regclass('public.llm_inferences') IS NOT NULL",
                ).fetch_one(pool).await.unwrap_or(false);
                if !ready {
                    continue;
                }
                if let Err(error) = extend_queued_leases(pool).await {
                    tracing::warn!(%error, "Could not renew queued Deep Claude leases");
                }
                if active.len() == MAX_ACTIVE {
                    continue;
                }
                match store.pending_scheduled_workers(WORKERS).await {
                    Ok(pending) => for (id, worker) in pending {
                        if active.len() == MAX_ACTIVE {
                            break;
                        }
                        if scheduled.values().any(|scheduled| *scheduled == id) {
                            continue;
                        }
                        let store = store.clone();
                        let pool = pool.clone();
                        let encryption = encryption.clone();
                        let executor = executor.clone();
                        let shutdown = shutdown.clone();
                        let Some(permit) = crate::core::health::rollout::enter() else { break };
                        let work = active.spawn(async move {
                            let _permit = permit;
                            if let Err(error) = run_queued(id, worker == RESUME_WORKER, &store, &pool, &encryption, &executor, shutdown).await {
                                tracing::warn!(inference_id = %id, %error, "Deep Claude inference awaits recovery");
                            }
                        });
                        scheduled.insert(work.id(), id);
                    },
                    Err(error) => tracing::warn!(%error, "Could not read the Deep Claude inference queue"),
                }
            }
        }
    }
    while active.join_next().await.is_some() {}
}

pub(super) async fn run_queued(
    id: Uuid,
    is_resume: bool,
    store: &InferenceStore,
    pool: &PgPool,
    encryption: &Encryption,
    executor: &ClaudeExecution,
    shutdown: CancellationToken,
) -> Result<Projection, InferenceError> {
    // A resumed queue entry may have outlasted the reservation after a backend
    // restart. Only an unstarted, still-authorized successor can renew it.
    if is_resume {
        let mut tx = pool.begin().await.map_err(|_| InferenceError::Storage)?;
        match resume::recover_unstarted(&mut tx, encryption, id).await {
            Ok(_) => tx.commit().await.map_err(|_| InferenceError::Storage)?,
            Err(
                InferenceError::Forbidden
                | InferenceError::Deadline
                | InferenceError::BudgetExhausted,
            ) => {
                tx.rollback().await.map_err(|_| InferenceError::Storage)?;
            }
            Err(error) => return Err(error),
        }
    }
    let Some(claim) = store.claim(id).await.map_err(store_error)? else {
        return project_terminal(pool, store, id, Some(encryption)).await;
    };
    if !matches!(
        claim.authority.scheduled_worker.as_deref(),
        Some(WORKER | RESUME_WORKER)
    ) {
        return Err(InferenceError::Forbidden);
    }
    let request =
        serde_json::from_value(claim.request.clone()).map_err(|_| InferenceError::Storage)?;
    let OriginClaim::Deep(deep) = decode_claim(id, &request, &claim.authority)? else {
        return Err(InferenceError::Forbidden);
    };
    if deep.driver != DeepDriver::ClaudeEmbedded {
        return Err(InferenceError::Forbidden);
    }
    claude::run_claimed(
        pool, store, encryption, executor, deep, request, claim, shutdown,
    )
    .await
}

/// Provider saturation can keep an admitted job in queue beyond the execution
/// lease. Extend only the exact, still-live source before its first claim.
async fn extend_queued_leases(pool: &PgPool) -> Result<(), InferenceError> {
    sqlx::query(
        "UPDATE public.deep_submissions d SET lease_until=clock_timestamp()+make_interval(secs=>$2::integer)
         FROM public.llm_inferences i, public.deep_sessions s
         WHERE d.lease_token=i.id AND d.session_id=s.id AND s.closed_at IS NULL
           AND s.target#>'{metadata,rust_native_text}'='true'::jsonb
           AND s.driver_code='claude_embedded' AND d.state='running' AND NOT d.stop_requested
           AND d.lease_until>clock_timestamp() AND d.lease_until<=clock_timestamp()+interval '10 seconds'
           AND i.status='queued' AND (i.deadline_at IS NULL OR i.deadline_at>clock_timestamp())
           AND i.authority->>'scheduled_worker'=ANY($1) AND i.authority->'manual_driver'='true'::jsonb
           AND i.authority#>>'{origin_claim,submission_id}'=d.id::text
           AND i.authority#>>'{origin_claim,session_id}'=s.id::text",
    )
    .bind(WORKERS)
    .bind(LEASE_SECONDS)
    .execute(pool)
    .await
    .map_err(|_| InferenceError::Storage)?;
    Ok(())
}
