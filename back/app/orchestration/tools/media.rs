//! Work and conversation turns share the provider and private analysis cache.
//! Each provider admission and publication checks the parent lease again.
use super::*;
use crate::app::{multimedia::analysis::Plan, orchestration::work::inference::tool_effects};

use futures_util::future::Either;

enum Operation {
    Read(Plan),
    Voice(native::audio_message::Grant),
}

const STORAGE: InferenceError = InferenceError::Storage;
const DENIED: InferenceError = InferenceError::Forbidden;
pub(crate) struct Pending {
    turn: Turn,
    chain: Chain,
    binding: Binding,
    call: EffectCall,
    plan: Operation,
}

pub(super) async fn prepare(
    tx: &mut Tx<'_>,
    turn: &Turn,
    chain: Chain,
    call: EffectCall,
    binding: Binding,
    key: &Encryption,
) -> Result<Progress, InferenceError> {
    let plan = if call.tool_name == "messenger_send_audio_message" {
        Operation::Voice(Box::pin(native::audio_message::prepare(
            tx, &turn.context, &binding, &call,
        )).await?)
    } else {
        match Box::pin(native::media::prepare(tx, &turn.context, &binding, &call, key)).await {
            Ok(plan) => Operation::Read(plan),
            Err(error) => return turn.reject_preparation(tx, key, chain, call, binding, error).await,
        }
    };
    if let Context::Work { claim, lease_token } = &turn.context {
        tool_effects::reserve(tx, claim, *lease_token, &call, &binding).await?;
    }
    let turn = Turn {
        history: turn.history.clone(),
        allowance: turn.allowance,
        definitions: Vec::new(),
        context: turn.context.clone(),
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
    pub(crate) async fn run(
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
            if matches!(turn.context, Context::Work { .. }) {
                crate::app::orchestration::work::execution::check_in_flight_in(
                    &mut tx,
                    parent.lease.inference_id,
                    request,
                    &parent.authority,
                )
                .await?;
            }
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
                let plan = match &mut self.plan {
                    Operation::Voice(grant) => {
                        let tx = Box::pin(authorize()).await?;
                        let state = crate::core::http::AppState {
                            pool: pool.clone(),
                            encryption: Some(Arc::new(key.clone())),
                            secure_cookies: false,
                            shutdown: stop.clone(),
                        };
                        return Box::pin(grant.synthesize(state, tx, &turn.context, call)).await.map(Either::Right);
                    }
                    Operation::Read(plan) => plan,
                };
                plan.decode(shutdown).await?;
                while plan.needs_speech() {
                    let tx = Box::pin(authorize()).await?;
                    Box::pin(
                        plan.transcribe_next(tx, pool.clone(), Some(key), stop.clone()),
                    )
                    .await?;
                }
                let tx = Box::pin(authorize()).await?;
                Box::pin(plan.execute(tx, pool.clone(), Some(key), stop.clone())).await.map(Either::Left)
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
        let (result, attachment) = match (&self.plan, answer) {
            (Operation::Read(plan), Either::Left(answer)) => {
                let result = Box::pin(plan.finish(&mut tx, Some(key), answer)).await?;
                if let Context::Work { claim, .. } = &turn.context {
                    let proof = plan.proof(&mut tx).await?;
                    tool_effects::save_media(&mut tx, claim, call, &proof, key).await?;
                }
                (result, None)
            }
            (Operation::Voice(grant), Either::Right(audio)) => {
                Box::pin(grant.deliver(&mut tx, &turn.context, call, &audio, None)).await?
            }
            _ => return Err(DENIED),
        };
        if let Context::Work { claim, .. } = &turn.context {
            tool_effects::finish(&mut tx, claim, call, binding, &result).await?;
        }
        let first = self.chain.reads.len();
        let mut chain = self.chain;
        chain.record(self.call, self.binding, Outcome::Completed(result), None)?;
        turn.trace_tools(&mut tx, &chain.reads[first..]).await?;
        let chain = turn.advance(&mut tx, chain, first, key).await?;
        if let Some(file) = attachment {
            tokio::spawn(async move {
                file.publish().await?;
                tx.commit().await.map_err(|_| STORAGE)
            }).await.map_err(|_| STORAGE)??;
        } else {
            tx.commit().await.map_err(|_| STORAGE)?;
        }
        Ok(Box::new(chain))
    }
}
