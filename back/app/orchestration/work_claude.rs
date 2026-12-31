use std::time::Duration;

use chrono::Utc;
use futures_util::{FutureExt, StreamExt};
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::app::{
    inference::contracts::{
        AIResult, AgentEvent, AgentStream, InferenceError, InferenceOrigin, InferenceRequest,
    },
    inference::store::{Changes, Claim, ExecutionControl, InferenceStore},
    orchestration::claude_execution::{ClaudeClaim, ClaudeExecution},
    work::Control,
};

use crate::app::orchestration::work::execution::{
    check_in_flight, lock_work, record_outcome, reserve_operation, store_error,
};
use crate::app::orchestration::work::inference::{WorkClaim, WorkDriver};

/// Run a native SDK turn for a Work whose worker already owns the attempt.
/// The caller supplies one stable inference ID for that turn. Its detached
/// Anthropic calls enter the physical journal only through the loopback gateway.
pub(crate) async fn stream_claude(
    execution: &ClaudeExecution,
    pool: &PgPool,
    id: Uuid,
    work: &WorkClaim,
    work_lease: Uuid,
    mut request: InferenceRequest,
    cancellation: CancellationToken,
) -> Result<AgentStream, InferenceError> {
    if work.driver != WorkDriver::ClaudeEmbedded {
        return Err(InferenceError::Forbidden);
    }
    if cancellation.is_cancelled() {
        return Err(InferenceError::Cancelled);
    }

    let store = InferenceStore::new(pool.clone());
    let mut transaction = pool.begin().await.map_err(|_| InferenceError::Storage)?;
    lock_work(&mut transaction, work.work_id).await?;
    reserve_operation(&store, &mut transaction, id, &request, work, work_lease).await?;
    if let Some(result) = record_outcome(&store, &mut transaction, id, work_lease).await? {
        transaction
            .commit()
            .await
            .map_err(|_| InferenceError::Storage)?;
        return Ok(terminal(result));
    }
    if crate::app::orchestration::work::inference::has_checkpoint(&mut transaction, work).await? {
        return Err(InferenceError::Unavailable(
            "Resume the existing Claude checkpoint before starting a turn.",
        ));
    }
    if store
        .has_active_manual_source_in(
            &mut transaction,
            id,
            crate::app::orchestration::work::execution::SOURCE_KIND,
            &work.work_id.to_string(),
            work_lease,
        )
        .await
        .map_err(store_error)?
    {
        return Err(InferenceError::Unavailable(
            "This Work already has an active Claude turn.",
        ));
    }
    transaction
        .commit()
        .await
        .map_err(|_| InferenceError::Storage)?;

    let Some(claim) = store.claim(id).await.map_err(store_error)? else {
        let result =
            read_back(pool, &store, id, work_lease)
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
    let claim = std::sync::Arc::new(claim);
    let started = execution
        .for_work_attempt(claim.clone())
        .stream_with_cancellation(
            ClaudeClaim::Work(work, work_lease),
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
                settle(pool, &store, &claim, work_lease, &failed, false).await?,
            ));
        }
    };
    Ok(observe(
        pool.clone(),
        store,
        claim,
        work_lease,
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

pub(crate) fn observe(
    pool: PgPool,
    store: InferenceStore,
    claim: std::sync::Arc<Claim>,
    work_lease: Uuid,
    request: InferenceRequest,
    events: AgentStream,
    cancellation: CancellationToken,
) -> AgentStream {
    Box::pin(async_stream::stream! {
        let _cancel_on_drop = cancellation.clone().drop_guard();
        let mut changes = Changes::new(claim.lease.inference_id);
        let mut control = match request.origin {
            InferenceOrigin::Work { work_id, .. } => Some(Control::subscribe(&pool, work_id)),
            _ => None,
        };
        // Authorize before polling the SDK for the first time. Later probes
        // may wait for a Work row held by a tool callback inside events.next().
        // Keep polling both futures until that callback can commit its receipt.
        let mut control_error = if cancellation.is_cancelled() {
            None
        } else {
            heartbeat(&pool, &store, &claim, &request).await.err()
        };
        if control_error.is_some() {
            cancellation.cancel();
        }
        let monitor = async {
            loop {
                tokio::select! {
                    _ = changes.changed() => {}
                    _ = async {
                        match &mut control {
                            Some(control) => control.wait().await,
                            None => tokio::time::sleep(Duration::from_secs(1)).await,
                        }
                    } => {}
                }
                if let Err(error) = heartbeat(&pool, &store, &claim, &request).await {
                    break error;
                }
            }
        };
        let mut watch = Box::pin(cancellation.run_until_cancelled(monitor).fuse());
        let id = claim.lease.inference_id;
        let mut events = crate::app::orchestration::events::AgentAttempt { call_id: request.run_id, attempt_id: claim.lease.attempt_id }.observe(&request, events);
        let mut result = loop {
            tokio::select! {
                biased;
                error = &mut watch => {
                    if let Some(error) = error {
                        control_error = Some(error);
                        cancellation.cancel();
                    }
                }
                event = events.next() => match event.map(|envelope| envelope.event) {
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
        // Drop any unfinished probe and its transaction before settlement.
        drop(watch);
        let origin_error = check_in_flight(&pool, id, &request, &claim.authority).await.err();
        if let Some(error) = origin_error.or(control_error) {
            result.fail(error);
        }
        let accepted = match settle(&pool, &store, &claim, work_lease, &result, origin_error.is_some()).await {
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
    work_lease: Uuid,
    result: &AIResult,
    interrupted: bool,
) -> Result<AIResult, InferenceError> {
    let lost = match store.finish(&claim.lease, result, interrupted).await {
        Ok(_) => false,
        Err(crate::app::inference::store::StoreError::LostLease) => true,
        Err(error) => return Err(store_error(error)),
    };
    read_back(pool, store, claim.lease.inference_id, work_lease)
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
    work_lease: Uuid,
) -> Result<Option<AIResult>, InferenceError> {
    let mut transaction = pool.begin().await.map_err(|_| InferenceError::Storage)?;
    let result = record_outcome(store, &mut transaction, id, work_lease).await?;
    transaction
        .commit()
        .await
        .map_err(|_| InferenceError::Storage)?;
    Ok(result)
}
