//! Consume the durable answer after the scheduler has restored capacity.
use super::*;
use work::inference::tool_effects;
const STORAGE: InferenceError = InferenceError::Storage;
const DENIED: InferenceError = InferenceError::Forbidden;

impl PendingBatch {
    pub(super) async fn await_answer(
        self: Box<Self>,
        pool: &PgPool,
        key: Option<&Encryption>,
        parent: &Claim,
        request: &InferenceRequest,
    ) -> Result<Box<Chain>, InferenceError> {
        let key = key.ok_or(DENIED)?;
        let Context::Work { claim, .. } = &self.turn.context else {
            return Err(DENIED);
        };
        let (call, _) = self.batch.queued.front().ok_or(DENIED)?;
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
        {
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
