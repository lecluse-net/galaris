use std::{sync::OnceLock, time::Duration};

use futures_util::StreamExt;
use tokio::time::{Instant, MissedTickBehavior, interval_at};
use tokio_util::sync::CancellationToken;

use crate::app::{
    inference::contracts::AgentEvent,
    code::checkout,
    conversation::{approval_wait::open_resume, deep_checkout, deep_text_admission::pending_text},
    conversation::execution_port::{
        claude::{ApprovalReceipt, SessionReceipt, SteeringSignal},
        claude_execution::ClaudeExecution,
    },
    inference::store::{Claim, ExecutionControl, StoreError},
};

use super::{
    AIResult, DeepClaim, Encryption, InferenceError, InferenceRequest, InferenceStore, OriginClaim,
    PgPool, Projection, Utc, check_bound_authority, claude_history, claude_queue, deep_stream,
    project_terminal, renew_origin, store_error,
};

const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(5);

/// The loopback gateway journals physical calls. The Deep owner records the
/// logical result and projects it into the canonical Chat history.
pub(super) async fn run_claimed(
    pool: &PgPool,
    store: &InferenceStore,
    encryption: &Encryption,
    executor: &ClaudeExecution,
    deep: DeepClaim,
    mut request: InferenceRequest,
    claim: Claim,
    cancellation: CancellationToken,
) -> Result<Projection, InferenceError> {
    if let Some(deadline) = claim.deadline_at {
        request.deadline_seconds = Some(
            (deadline - Utc::now())
                .to_std()
                .unwrap_or_default()
                .as_secs_f64()
                .max(0.000_001),
        );
    }
    let approval = ApprovalReceipt::default();
    let (mut result, interrupted) = drive(
        pool,
        store,
        encryption,
        executor,
        &deep,
        request,
        &claim,
        cancellation,
        approval.clone(),
    )
    .await;
    // The host receipt is set only after the domain has parked the exact
    // source. Close this inference segment with its accounting, but never
    // turn the intentional pause into a Deep failure or assistant reply.
    let parked = approval.request_id().is_some();
    if parked {
        result.success = false;
        result.result.clear();
        result.structured_output = None;
        result.metadata.remove("error");
        result
            .metadata
            .insert("waiting_for_authorization".into(), true.into());
    }
    match store
        .finish(&claim.lease, &result, interrupted || parked)
        .await
    {
        Ok(_) | Err(StoreError::LostLease) => {}
        Err(error) => return Err(store_error(error)),
    }
    if parked {
        return Ok(Projection::Recorded);
    }
    project_terminal(pool, store, claim.lease.inference_id, Some(encryption)).await
}

async fn drive(
    pool: &PgPool,
    store: &InferenceStore,
    encryption: &Encryption,
    executor: &ClaudeExecution,
    deep: &DeepClaim,
    mut request: InferenceRequest,
    claim: &Claim,
    cancellation: CancellationToken,
    approval: ApprovalReceipt,
) -> (AIResult, bool) {
    let driver_cancellation = cancellation.child_token();
    let _stop_driver = driver_cancellation.clone().drop_guard();
    let mut result = AIResult::new(&request);
    if cancellation.is_cancelled() {
        result.fail(InferenceError::Cancelled);
        return (result, true);
    }
    let resumed = claim.authority.scheduled_worker.as_deref() == Some(claude_queue::RESUME_WORKER);
    let image = claim.authority.conversation_image.as_ref();
    let mut changes = crate::app::inference::store::Changes::new(claim.lease.inference_id);
    if let Err(error) = renew_origin(
        pool,
        claim.lease.inference_id,
        &request,
        &claim.authority,
        Some(encryption),
        resumed,
    )
    .await
    {
        result.fail(error);
        return (result, true);
    }
    let source = OriginClaim::Deep(deep.clone());
    let (mut history, continuation, current) = match async {
        let mut transaction = pool.begin().await.map_err(|_| InferenceError::Storage)?;
        let continuation = if resumed {
            Some(open_resume(&mut transaction, encryption, deep).await?)
        } else {
            None
        };
        let current = check_bound_authority(
            &mut transaction,
            &source,
            &claim.authority,
            Some(encryption),
            None,
        )
        .await?;
        current.validate_prompt_history(&request)?;
        let context = if image.is_some() {
            None
        } else {
            claude_history::prepare(&mut transaction, deep, encryption).await?
        };
        transaction
            .commit()
            .await
            .map_err(|_| InferenceError::Storage)?;
        Ok((context, continuation, current))
    }
    .await
    {
        Ok(context) => context,
        Err(error) => {
            result.fail(error);
            return (result, true);
        }
    };
    if let Some(binding) = current.checkout {
        let Some(requester) = current.requester_user_id else {
            result.fail(InferenceError::Forbidden);
            return (result, true);
        };
        let instructions = tokio::select! {
            biased;
            _ = cancellation.cancelled() => Err(InferenceError::Cancelled),
            note = checkout::project_instructions(pool,
                binding.scope(current.room_id, deep.agent_id, requester), &binding.fence, encryption,
            ) => note.map_err(deep_checkout::rejection),
        };
        match instructions {
            Ok(Some(note)) => request.system_prompt.push_str(&note),
            Ok(None) => {},
            Err(error) => {
                result.fail(error);
                return (result, error == InferenceError::Cancelled);
            }
        }
    }
    let receipt = SessionReceipt::default();
    let steering = SteeringSignal::default();
    let executor = executor.for_attempt(claim.lease.attempt_id);
    let stream = match (continuation, image) {
        (None, Some(image)) => {
            executor
                .stream_chat_image(deep, request.clone(), driver_cancellation.clone(), image)
                .await
        }
        (Some(_), Some(_)) => Err(InferenceError::Forbidden),
        (Some(continuation), None) => {
            executor
                .stream_tool_continuation(
                    deep,
                    request.clone(),
                    driver_cancellation.clone(),
                    continuation,
                    receipt.clone(),
                )
                .await
        }
        (None, None) => {
            executor
                .stream_text_session_with_steering(
                    deep,
                    request.clone(),
                    driver_cancellation.clone(),
                    history.as_mut().map(|context| {
                        (context.previous.take(), receipt.clone(), approval.clone())
                    }),
                    steering.clone(),
                )
                .await
        }
    };
    let events = match stream {
        Ok(events) => events,
        Err(error) => {
            result.fail(error);
            return (result, error == InferenceError::Cancelled);
        }
    };
    let mut events = crate::app::conversation::execution_port::events::AgentAttempt {
        call_id: request.run_id,
        attempt_id: claim.lease.attempt_id,
    }
    .observe(&request, events);
    let replacement = OnceLock::new();
    let (mut preview, publisher) = deep_stream::channel();
    let control_error = {
        // The MCP callback can already hold the room lock when renewal begins.
        // Keep polling the stream while renewal waits for the callback to commit.
        let monitor = async {
            let mut heartbeat =
                interval_at(Instant::now() + HEARTBEAT_INTERVAL, HEARTBEAT_INTERVAL);
            heartbeat.set_missed_tick_behavior(MissedTickBehavior::Delay);
            loop {
                tokio::select! {
                    _ = heartbeat.tick() => {},
                    _ = changes.changed() => {},
                }
                let error = match store.heartbeat(&claim.lease).await {
                    Ok(ExecutionControl::Running) => {
                        let renewed = renew_origin(
                            pool,
                            claim.lease.inference_id,
                            &request,
                            &claim.authority,
                            Some(encryption),
                            true,
                        )
                        .await;
                        if matches!(renewed, Ok(true))
                            && !resumed
                            && image.is_none()
                            && replacement.get().is_none()
                        {
                            match async {
                                let mut db =
                                    pool.begin().await.map_err(|_| InferenceError::Storage)?;
                                let target =
                                    pending_text::redirect_requested(&mut db, deep).await?;
                                db.commit().await.map_err(|_| InferenceError::Storage)?;
                                Ok::<_, InferenceError>(target)
                            }
                            .await
                            {
                                Ok(Some(target)) => {
                                    if replacement.set(target).is_ok() {
                                        steering.request();
                                    }
                                }
                                Ok(None) => {}
                                Err(error) => tracing::warn!(submission_id=%deep.submission_id,
                                    %error, "Could not read the pending Deep redirect"),
                            }
                        }
                        renewed.err()
                    }
                    Ok(ExecutionControl::Expired) => Some(InferenceError::Deadline),
                    Ok(ExecutionControl::Pause | ExecutionControl::Stop) => {
                        Some(InferenceError::Cancelled)
                    }
                    Err(error) => Some(store_error(error)),
                };
                if let Some(error) = error {
                    break error;
                }
            }
        };
        let consume = async {
            while let Some(envelope) = events.next().await {
                match envelope.event {
                    AgentEvent::Message { message } => preview.observe(&message).await,
                    AgentEvent::Result { result: terminal } => {
                        result = *terminal;
                        drop(preview);
                        return;
                    }
                }
            }
            result.fail(InferenceError::Protocol(
                "Claude Agent closed without a terminal result.",
            ));
        };
        let publish = async {
            tokio::select! {
                _ = driver_cancellation.cancelled() => {}
                _ = publisher.publish(pool, encryption, deep, &claim.authority) => {}
            }
        };
        // A slow preview may apply backpressure. Keep renewing independently
        // even while draining the last batch. Cancellation drops the receiver
        // and wakes a pending send before waiting for the terminal event.
        let drain = async {
            tokio::join!(consume, publish);
        };
        tokio::pin!(drain);
        tokio::select! {
            biased;
            error = monitor => {
                driver_cancellation.cancel();
                drain.await;
                Some(error)
            }
            _ = &mut drain => None,
        }
    };
    if let Some(error) = control_error {
        result.fail(error);
    }
    let redirected = replacement.get().copied().filter(|_| {
        !cancellation.is_cancelled() && control_error.is_none() && steering.confirmed()
    });
    if let Some(target) = redirected {
        // This proof commits with the logical result, before projection
        // can release either submission or recover after a restart.
        result.metadata.insert(
            pending_text::REDIRECT_RESULT_FIELD.into(),
            target.to_string().into(),
        );
    }
    let interrupted = redirected.is_some()
        || cancellation.is_cancelled()
        || control_error == Some(InferenceError::Cancelled);
    if result.success
        && !interrupted
        && let (Some(context), Some(tape)) = (history, receipt.take())
        && let Err(error) = async {
            let mut transaction = pool.begin().await.map_err(|_| InferenceError::Storage)?;
            if !source.lock_room(&mut transaction).await? {
                return Err(InferenceError::Forbidden);
            }
            check_bound_authority(
                &mut transaction,
                &source,
                &claim.authority,
                Some(encryption),
                None,
            )
            .await?;
            claude_history::stage(&mut transaction, deep, encryption, context, tape).await?;
            transaction
                .commit()
                .await
                .map_err(|_| InferenceError::Storage)
        }
        .await
    {
        tracing::warn!(submission_id = %deep.submission_id, %error, "Could not retain Claude Deep text continuity");
    }
    (result, interrupted)
}
