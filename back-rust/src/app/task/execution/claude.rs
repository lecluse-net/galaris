use std::time::Duration;

use chrono::Utc;
use futures_util::StreamExt;
use sqlx::PgPool;
use tokio::time::MissedTickBehavior;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::app::{
    agent::contracts::{AIResult, AgentEvent, AgentStream, InferenceError, InferenceRequest},
    harness::claude_execution::{ClaudeClaim, ClaudeExecution},
    llm::store::{Claim, ExecutionControl, InferenceStore},
};

use super::{
    TaskClaim, TaskDriver, check_in_flight, lock_task, record_outcome, reserve_operation,
    store_error,
};

/// Run a native SDK turn for a Task whose worker already owns the attempt.
/// The caller supplies one stable inference ID for that turn. Its detached
/// Anthropic calls enter the physical journal only through the loopback gateway.
pub(crate) async fn stream_claude(
    execution: &ClaudeExecution,
    pool: &PgPool,
    id: Uuid,
    task: &TaskClaim,
    task_lease: Uuid,
    mut request: InferenceRequest,
    cancellation: CancellationToken,
) -> Result<AgentStream, InferenceError> {
    if task.driver != TaskDriver::ClaudeEmbedded {
        return Err(InferenceError::Forbidden);
    }
    if cancellation.is_cancelled() {
        return Err(InferenceError::Cancelled);
    }

    let store = InferenceStore::new(pool.clone());
    let mut transaction = pool.begin().await.map_err(|_| InferenceError::Storage)?;
    lock_task(&mut transaction, task.task_id).await?;
    reserve_operation(&store, &mut transaction, id, &request, task, task_lease).await?;
    if let Some(result) = record_outcome(&store, &mut transaction, id, task_lease).await? {
        transaction
            .commit()
            .await
            .map_err(|_| InferenceError::Storage)?;
        return Ok(terminal(result));
    }
    // Authenticating a Claude checkpoint does not restore its session or tool
    // effects. An existing checkpoint belongs to its original execution path.
    let has_checkpoint: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM public.tasks t JOIN public.task_attempts a ON a.task_id=t.id
          WHERE t.id=$1 AND a.id=$2
            AND (NULLIF(t.data->'_agent_run_checkpoint','null'::jsonb) IS NOT NULL
                 OR NULLIF(a.data->'agent_checkpoint','null'::jsonb) IS NOT NULL))",
    )
    .bind(task.task_id)
    .bind(task.attempt_id)
    .fetch_one(&mut *transaction)
    .await
    .map_err(|_| InferenceError::Storage)?;
    if has_checkpoint {
        return Err(InferenceError::Unavailable(
            "Resume the existing Claude checkpoint before starting a turn.",
        ));
    }
    if store
        .has_active_manual_source_in(
            &mut transaction,
            id,
            super::SOURCE_KIND,
            &task.task_id.to_string(),
            task_lease,
        )
        .await
        .map_err(store_error)?
    {
        return Err(InferenceError::Unavailable(
            "This Task already has an active Claude turn.",
        ));
    }
    transaction
        .commit()
        .await
        .map_err(|_| InferenceError::Storage)?;

    let Some(claim) = store.claim(id).await.map_err(store_error)? else {
        let result =
            read_back(pool, &store, id, task_lease)
                .await?
                .ok_or(InferenceError::Unavailable(
                    "The Claude turn is already being executed.",
                ))?;
        return Ok(terminal(result));
    };
    if let Some(deadline) = claim.deadline_at {
        request.deadline_seconds = Some(
            (deadline - Utc::now())
                .to_std()
                .unwrap_or_default()
                .as_secs_f64()
                .max(0.000_001),
        );
    }
    let cancellation = cancellation.child_token();
    let started = execution
        .stream_with_cancellation(
            ClaudeClaim::Task(task, task_lease),
            request.clone(),
            cancellation.clone(),
        )
        .await;
    let events = match started {
        Ok(events) => events,
        Err(error) => {
            let mut failed = AIResult::new(&request);
            failed.fail(error);
            return Ok(terminal(
                settle(pool, &store, &claim, task_lease, &failed, false).await?,
            ));
        }
    };
    Ok(observe(
        pool.clone(),
        store,
        claim,
        task_lease,
        request,
        events,
        cancellation,
    ))
}

fn terminal(result: AIResult) -> AgentStream {
    Box::pin(futures_util::stream::once(async move {
        AgentEvent::Result {
            result: Box::new(result),
        }
    }))
}

fn observe(
    pool: PgPool,
    store: InferenceStore,
    claim: Claim,
    task_lease: Uuid,
    request: InferenceRequest,
    mut events: AgentStream,
    cancellation: CancellationToken,
) -> AgentStream {
    Box::pin(async_stream::stream! {
        let _cancel_on_drop = cancellation.clone().drop_guard();
        let mut clock = tokio::time::interval(Duration::from_secs(1));
        clock.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut control_error = None;
        let id = claim.lease.inference_id;
        let mut result = loop {
            tokio::select! {
                biased;
                _ = clock.tick(), if !cancellation.is_cancelled() => {
                    if let Err(error) = heartbeat(&pool, &store, &claim, &request).await {
                        control_error = Some(error);
                        cancellation.cancel();
                    }
                }
                event = events.next() => match event {
                    Some(AgentEvent::Message { message }) => yield AgentEvent::Message { message },
                    Some(AgentEvent::Result { result }) => break *result,
                    None => {
                        let mut failed = AIResult::new(&request);
                        failed.fail(InferenceError::Protocol("Claude stopped without a terminal result."));
                        break failed;
                    }
                },
            }
        };
        let origin_error = check_in_flight(&pool, id, &request, &claim.authority).await.err();
        if let Some(error) = origin_error.or(control_error) {
            result.fail(error);
        }
        let accepted = match settle(&pool, &store, &claim, task_lease, &result, origin_error.is_some()).await {
            Ok(result) => result,
            Err(error) => {
                result.fail(error);
                result
            }
        };
        yield AgentEvent::Result { result: Box::new(accepted) };
    })
}

async fn heartbeat(
    pool: &PgPool,
    store: &InferenceStore,
    claim: &Claim,
    request: &InferenceRequest,
) -> Result<(), InferenceError> {
    check_in_flight(pool, claim.lease.inference_id, request, &claim.authority).await?;
    match store.heartbeat(&claim.lease).await.map_err(store_error)? {
        ExecutionControl::Running => Ok(()),
        ExecutionControl::Pause | ExecutionControl::Stop => Err(InferenceError::Cancelled),
        ExecutionControl::Expired => Err(InferenceError::Deadline),
    }
}

async fn settle(
    pool: &PgPool,
    store: &InferenceStore,
    claim: &Claim,
    task_lease: Uuid,
    result: &AIResult,
    interrupted: bool,
) -> Result<AIResult, InferenceError> {
    let lost = match store.finish(&claim.lease, result, interrupted).await {
        Ok(_) => false,
        Err(super::StoreError::LostLease) => true,
        Err(error) => return Err(store_error(error)),
    };
    read_back(pool, store, claim.lease.inference_id, task_lease)
        .await?
        .ok_or(if lost {
            InferenceError::Forbidden
        } else {
            InferenceError::Storage
        })
}

async fn read_back(
    pool: &PgPool,
    store: &InferenceStore,
    id: Uuid,
    task_lease: Uuid,
) -> Result<Option<AIResult>, InferenceError> {
    let mut transaction = pool.begin().await.map_err(|_| InferenceError::Storage)?;
    let result = record_outcome(store, &mut transaction, id, task_lease).await?;
    transaction
        .commit()
        .await
        .map_err(|_| InferenceError::Storage)?;
    Ok(result)
}
