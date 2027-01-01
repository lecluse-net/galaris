//! Commit the prompt before yielding the provider slot. Subscribe before
//! reading the durable reply so an immediate click cannot be missed.
use super::*;
use work::inference::tool_effects;
const STORAGE: InferenceError = InferenceError::Storage;
const DENIED: InferenceError = InferenceError::Forbidden;

impl PendingBatch {
    pub(super) async fn await_answer(
        self: Box<Self>,
        store: &InferenceStore,
        pool: &PgPool,
        key: Option<&Encryption>,
        parent: &Claim,
        request: &InferenceRequest,
        shutdown: &CancellationToken,
    ) -> Result<Box<Chain>, InferenceError> {
        let key = key.ok_or(DENIED)?;
        let Context::Work { claim, .. } = &self.turn.context else {
            return Err(DENIED);
        };
        let (call, _) = self.batch.queued.front().ok_or(DENIED)?;
        // Only a live embedded SDK callback owns its transport. Native runs
        // arrive here after the scheduler has reclaimed capacity for an answer.
        let embedded = claim.driver == work::inference::WorkDriver::ClaudeEmbedded;
        let mut wake = crate::app::work::control::Control::subscribe(pool, claim.work_id);
        let mut clock = tokio::time::interval(WORKER_INTERVAL);
        clock.set_missed_tick_behavior(MissedTickBehavior::Delay);
        while embedded {
            let ready =
                crate::app::work::questions::ready(pool, claim.attempt_id, call.operation_id)
                    .await
                    .map_err(|_| STORAGE)?
                    .ok_or(InferenceError::Cancelled)?;
            if ready {
                break;
            }
            tokio::select! {
                biased;
                _=shutdown.cancelled()=>return Err(InferenceError::Cancelled),
                _=clock.tick()=>{
                    let control=store.heartbeat(&parent.lease).await.map_err(|_|STORAGE)?;
                    if control!=ExecutionControl::Running{return Err(control_failure(control))}
                    check_origin(pool,Some(key),parent,request).await?;
                }
                _=wake.changed()=>{}
            }
        }
        let mut tx = pool.begin().await.map_err(|_| STORAGE)?;
        Box::pin(self.check(&mut tx, parent, request, key)).await?;
        let answer =
            crate::app::work::questions::take(&mut tx, claim.attempt_id, call.operation_id)
                .await
                .map_err(|_| STORAGE)?
                .ok_or(InferenceError::Cancelled)?;
        let Self {
            turn,
            mut chain,
            mut batch,
            ..
        } = *self;
        let (call, binding) = batch.queued.pop_front().ok_or(DENIED)?;
        let Context::Work { claim, .. } = &turn.context else {
            return Err(DENIED);
        };
        Box::pin(native::verify(&mut tx, &turn.context, &binding, &call)).await?;
        tool_effects::finish(&mut tx, claim, &call, &binding, &answer).await?;
        chain.record(call, binding, Outcome::Completed(answer), None)?;
        turn.trace_tools(&mut tx, &chain.reads[batch.first..])
            .await?;
        let proposal = chain.reads.last().ok_or(DENIED)?.call.turn_id;
        let next = Box::pin(turn.advance(&mut tx, chain, batch.first, key)).await?;
        if !embedded {
            approval_checkpoint::locked(&mut tx, parent).await?;
            turn.save_batch(
                &mut tx,
                parent.lease.inference_id,
                parent.lease.attempt_id,
                proposal,
                key,
                &next,
                &Batch {
                    first: batch.first,
                    queued: Default::default(),
                },
            )
            .await?;
        }
        tx.commit().await.map_err(|_| STORAGE)?;
        Ok(Box::new(next))
    }
}
