//! A status probe runs after committing the completed provider call. The
//! worker keeps its lease but does not hold a database lock during SSH.
use super::*;
use crate::app::console::Probe;
const DENIED: InferenceError = InferenceError::Forbidden;
const STORAGE: InferenceError = InferenceError::Storage;

pub(in crate::app::llm::worker) struct Pending {
    turn: Turn,
    chain: Chain,
    binding: Binding,
    call: EffectCall,
    probe: Probe,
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
    let probe = Box::pin(native::console_probe(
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
        context: Context::Work {
            claim: claim.clone(),
            lease_token: *lease_token,
        },
        definitions: Vec::new(),
        chain: turn.chain.clone(),
    };
    Ok(Progress::Console(Box::new(Pending {
        turn,
        chain,
        binding,
        call,
        probe,
    })))
}

impl Pending {
    pub(in crate::app::llm::worker) async fn run(
        self: Box<Self>,
        store: &InferenceStore,
        pool: &PgPool,
        key: Option<&Encryption>,
        parent: &Claim,
        request: &InferenceRequest,
        shutdown: &CancellationToken,
    ) -> Result<Box<Chain>, InferenceError> {
        let key = key.ok_or(DENIED)?;
        let Self {
            turn,
            mut chain,
            binding,
            call,
            probe,
        } = *self;
        let signature = probe.binding;
        let mut clock = tokio::time::interval(WORKER_INTERVAL);
        clock.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut pending = Box::pin(probe.inspect());
        let result = loop {
            tokio::select! {
                biased;
                _=shutdown.cancelled()=>return Err(InferenceError::Cancelled),
                _=clock.tick()=>{
                    let control=store.heartbeat(&parent.lease).await.map_err(|_|STORAGE)?;
                    if control!=ExecutionControl::Running{return Err(control_failure(control))}
                    check_origin(pool,Some(key),parent,request).await?;
                }
                result=&mut pending=>break result,
            }
        };
        let mut tx = pool.begin().await.map_err(|_| STORAGE)?;
        work::execution::check_in_flight_in(
            &mut tx,
            parent.lease.inference_id,
            request,
            &parent.authority,
        )
        .await?;
        turn.verify(&mut tx, Some(key)).await?;
        let now = Box::pin(native::console_probe(
            &mut tx,
            &turn.context,
            &binding,
            &call,
            key,
        ))
        .await?;
        if now.binding != signature {
            return Err(DENIED);
        }
        let first = chain.reads.len();
        chain.record(call, binding, Outcome::Completed(result), None)?;
        turn.trace_tools(&mut tx, &chain.reads[first..]).await?;
        let next = turn.advance(&mut tx, chain, first, key).await?;
        tx.commit().await.map_err(|_| STORAGE)?;
        Ok(Box::new(next))
    }
}
