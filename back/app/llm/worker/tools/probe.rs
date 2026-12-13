//! Remote operations run after committing the completed provider call. The
//! worker keeps its lease without holding database locks during network I/O.
use super::*;
use crate::app::{console, services::native_capabilities::search};
const DENIED: InferenceError = InferenceError::Forbidden;
const STORAGE: InferenceError = InferenceError::Storage;

enum Probe {
    Attachment(Box<crate::app::file_share::archive_read::Plan>),
    Console(Box<console::Probe>),
    Search(search::Plan),
    Observation(Box<crate::app::browser::session::Plan>),
    Browser(Box<crate::app::browser::session::Plan>),
}

impl Probe {
    async fn admit(
        tx: &mut Tx<'_>,
        context: &Context,
        binding: &Binding,
        call: &EffectCall,
        key: &Encryption,
    ) -> Result<Self, InferenceError> {
        if matches!(call.tool_name.as_str(), "file_read" | "file_info") {
            let plan = Box::pin(native::attachment_plan(tx, context, binding, call)).await?;
            return Ok(Self::Attachment(Box::new(plan)));
        }
        if native::browser::needs_observation(binding) {
            return Box::pin(native::browser::observation_plan(
                tx, context, binding, call,
            ))
            .await
            .map(Self::Observation);
        }
        if native::browser::direct(binding) {
            return Box::pin(native::browser::prepare(tx, context, binding, call))
                .await
                .map(Self::Browser);
        }
        if native::search::direct(binding) {
            return Box::pin(native::search::prepare(tx, context, binding, call))
                .await
                .map(Self::Search);
        }
        let probe = Box::pin(native::console_probe(tx, context, binding, call, key)).await?;
        Ok(Self::Console(Box::new(probe)))
    }

    fn signature(&self) -> Value {
        match self {
            Self::Attachment(plan) => json!(plan.signature()),
            Self::Console(probe) => json!(probe.binding),
            Self::Search(plan) => plan.snapshot(),
            Self::Observation(plan) | Self::Browser(plan) => plan.signature(),
        }
    }

    async fn inspect(
        self,
        pool: &PgPool,
        key: &Encryption,
        shutdown: &CancellationToken,
    ) -> Result<Value, InferenceError> {
        match self {
            Self::Attachment(plan) => {
                let state = crate::core::http::AppState {
                    pool: pool.clone(),
                    encryption: Some(std::sync::Arc::new(key.clone())),
                    secure_cookies: false,
                    shutdown: shutdown.clone(),
                };
                let result = Box::pin(plan.execute(&state)).await?;
                Ok(Value::String(result.to_string()))
            }
            Self::Console(probe) => Ok(probe.inspect().await),
            Self::Search(plan) => Ok(plan.execute().await),
            Self::Observation(plan) => plan.observe().await,
            Self::Browser(plan) => plan.execute(pool).await,
        }
    }
}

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
    let probe = Box::pin(Probe::admit(tx, &turn.context, &binding, &call, key)).await?;
    if matches!(probe, Probe::Browser(_)) {
        work::inference::tool_effects::reserve(tx, claim, *lease_token, &call, &binding).await?;
    }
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
    Ok(Progress::Probe(Box::new(Pending {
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
    ) -> Result<Option<Box<Chain>>, InferenceError> {
        let key = key.ok_or(DENIED)?;
        let Self {
            turn,
            mut chain,
            mut binding,
            call,
            probe,
        } = *self;
        let signature = probe.signature();
        let mut clock = tokio::time::interval(WORKER_INTERVAL);
        clock.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut pending = Box::pin(probe.inspect(pool, key, shutdown));
        let result = loop {
            tokio::select! {
                biased;
                _=shutdown.cancelled()=>return Err(InferenceError::Cancelled),
                _=clock.tick()=>{
                    let control=store.heartbeat(&parent.lease).await.map_err(|_|STORAGE)?;
                    if control!=ExecutionControl::Running{return Err(control_failure(control))}
                    check_origin(pool,Some(key),parent,request).await?;
                }
                result=&mut pending=>break result?,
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
        let now = Box::pin(Probe::admit(&mut tx, &turn.context, &binding, &call, key)).await?;
        if now.signature() != signature {
            return Err(DENIED);
        }
        if matches!(now, Probe::Observation(_)) {
            native::browser::bind_observation(&mut binding, &result)?;
            let batch = Batch {
                first: chain.reads.len(),
                queued: [(call, binding)].into(),
            };
            let Progress::Waiting(id) =
                Box::pin(turn.dispatch(&mut tx, parent.lease.inference_id, key, chain, batch))
                    .await?
            else {
                return Err(DENIED);
            };
            store
                .park_tool_in(&mut tx, &parent.lease, id)
                .await
                .map_err(|_| STORAGE)?;
            tx.commit().await.map_err(|_| STORAGE)?;
            return Ok(None);
        }
        let attachment = match &now {
            Probe::Attachment(plan) => Some(plan.signature()),
            _ => None,
        };
        let result = if let Probe::Browser(plan) = now {
            let Context::Work { claim, .. } = &turn.context else {
                return Err(DENIED);
            };
            let result = Box::pin(plan.publish(&mut tx, call.operation_id, result)).await?;
            work::inference::tool_effects::finish(&mut tx, claim, &call, &binding, &result).await?;
            result
        } else {
            result
        };
        let first = chain.reads.len();
        chain.record(call, binding, Outcome::Completed(result), None)?;
        chain.reads.last_mut().ok_or(STORAGE)?.attachment = attachment;
        turn.trace_tools(&mut tx, &chain.reads[first..]).await?;
        let next = turn.advance(&mut tx, chain, first, key).await?;
        tx.commit().await.map_err(|_| STORAGE)?;
        Ok(Some(Box::new(next)))
    }
}
