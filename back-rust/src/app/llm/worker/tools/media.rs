//! A Work owns the provider reservation and its private Memory receipt.
//! Each provider admission and publication checks the parent lease again.
use super::*;
use crate::app::{multimedia::analysis::Plan, work::inference::tool_effects};

const STORAGE: InferenceError = InferenceError::Storage;
const DENIED: InferenceError = InferenceError::Forbidden;
pub(in crate::app::llm::worker) struct Pending {
    turn: Turn,
    chain: Chain,
    binding: Binding,
    call: EffectCall,
    plan: Plan,
}

pub(super) async fn prepare(
    tx: &mut Tx<'_>,
    turn: &Turn,
    chain: Chain,
    call: EffectCall,
    binding: Binding,
    key: &Encryption,
) -> Result<Progress, InferenceError> {
    let Context::Work { claim, lease_token } = &turn.context else {
        return Err(DENIED);
    };
    let plan = Box::pin(native::media::prepare(
        tx,
        &turn.context,
        &binding,
        &call,
        key,
    ))
    .await?;
    let turn = Turn {
        history: turn.history.clone(),
        allowance: turn.allowance,
        definitions: Vec::new(),
        context: Context::Work {
            claim: claim.clone(),
            lease_token: *lease_token,
        },
        chain: turn.chain.clone(),
    };
    Ok(Progress::Media(Box::new(Pending {
        turn,
        chain,
        binding,
        call,
        plan,
    })))
}

impl Pending {
    pub(in crate::app::llm::worker) async fn run(
        mut self: Box<Self>,
        store: &InferenceStore,
        pool: &PgPool,
        key: Option<&Encryption>,
        parent: &Claim,
        request: &InferenceRequest,
        shutdown: &CancellationToken,
    ) -> Result<Box<Chain>, InferenceError> {
        let key = key.ok_or(DENIED)?;
        let turn = &self.turn;
        let binding = &self.binding;
        let call = &self.call;
        let authorize = || async {
            let mut tx = pool.begin().await.map_err(|_| STORAGE)?;
            store
                .check_tool_lease_in(&mut tx, &parent.lease)
                .await
                .map_err(|_| DENIED)?;
            work::execution::check_in_flight_in(
                &mut tx,
                parent.lease.inference_id,
                request,
                &parent.authority,
            )
            .await?;
            turn.verify(&mut tx, Some(key)).await?;
            native::verify(&mut tx, &turn.context, binding, call).await?;
            Ok::<_, InferenceError>(tx)
        };
        let answer = {
            let mut clock = tokio::time::interval(WORKER_INTERVAL);
            clock.set_missed_tick_behavior(MissedTickBehavior::Delay);
            let stop = shutdown.child_token();
            let _cancel = stop.clone().drop_guard();
            let mut pending = Box::pin(async {
                self.plan.decode(shutdown).await?;
                while self.plan.needs_speech() {
                    let tx = Box::pin(authorize()).await?;
                    Box::pin(
                        self.plan
                            .transcribe_next(tx, pool.clone(), Some(key), stop.clone()),
                    )
                    .await?;
                }
                let tx = Box::pin(authorize()).await?;
                Box::pin(self.plan.execute(tx, pool.clone(), Some(key), stop.clone())).await
            });
            // The admission transaction takes the lease lock. Poll both futures
            // concurrently even if heartbeat waits for that transaction.
            let keep_alive = async {
                loop {
                    clock.tick().await;
                    let control = store.heartbeat(&parent.lease).await.map_err(|_| STORAGE)?;
                    if control != ExecutionControl::Running {
                        return Err(control_failure(control));
                    }
                    check_origin(pool, Some(key), parent, request).await?;
                }
            };
            tokio::select! {
                biased;
                _=shutdown.cancelled()=>return Err(InferenceError::Cancelled),
                value=&mut pending=>value?,
                status=keep_alive=>return status,
            }
        };
        let mut tx = Box::pin(authorize()).await?;
        let result = Box::pin(self.plan.finish(&mut tx, Some(key), answer)).await?;
        let proof = self.plan.proof(&mut tx).await?;
        let Context::Work { claim, .. } = &turn.context else {
            return Err(DENIED);
        };
        tool_effects::save_media(&mut tx, claim, call, &proof, key).await?;
        tool_effects::finish(&mut tx, claim, call, binding, &result).await?;
        let first = self.chain.reads.len();
        let mut chain = self.chain;
        chain.record(self.call, self.binding, Outcome::Completed(result), None)?;
        turn.trace_tools(&mut tx, &chain.reads[first..]).await?;
        let chain = turn.advance(&mut tx, chain, first, key).await?;
        tx.commit().await.map_err(|_| STORAGE)?;
        Ok(Box::new(chain))
    }
}
