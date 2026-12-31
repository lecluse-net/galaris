//! Remote operations run after committing the completed provider call. The
//! worker keeps its lease without holding database locks during network I/O.
use super::*;
use native::probe::Probe;
const DENIED: InferenceError = InferenceError::Forbidden;
const STORAGE: InferenceError = InferenceError::Storage;

pub(crate) struct Pending {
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
    let admitted = Box::pin(Probe::admit(tx, &turn.context, &binding, &call, key)).await;
    if claim.driver == crate::app::orchestration::work::inference::WorkDriver::ClaudeEmbedded && native::browser::direct(&binding) {
        // Only failures known before reservation are safe to report as
        // rejected. A lost response after a click may hide a real effect.
        let refusal = match &admitted {
            Err(InferenceError::InvalidRequest(_)) => Some(match call.tool_name.as_str() {
                "browser_open" => "Invalid browser arguments. Supply url as an HTTP or HTTPS URL without credentials. No browser session was opened.",
                "browser_navigate" => "Invalid browser arguments. Use the session_id from browser_open and supply url as an HTTP or HTTPS URL without credentials.",
                "browser_click" | "browser_type" => "Invalid browser arguments. Use the session_id from browser_open and an exact element ref from the latest page.",
                _ => "Invalid browser arguments. Use the session_id from browser_open and the fields declared for this action.",
            }),
            Ok(Probe::Browser(_)) if !crate::app::browser::session::executor_configured().await => Some(
                "The browser executor is not configured for this installation. No browser action ran. Do not retry until it is available."
            ),
            _ => None,
        };
        if let Some(message) = refusal {
            return turn.reject_local(tx, key, chain, call, binding, message).await;
        }
    }
    if native::search::direct(&binding)
        && let Err(error @ InferenceError::InvalidRequest(_)) = admitted
    {
        return Box::pin(turn.reject_preparation(tx, key, chain, call, binding, error)).await;
    }
    let probe = admitted?;
    if matches!(probe, Probe::Command(_)) {
        crate::app::orchestration::work::inference::tool_effects::reserve_external(tx, claim, *lease_token, &call, &binding)
            .await?;
    } else if matches!(probe, Probe::Browser(_)) {
        crate::app::orchestration::work::inference::tool_effects::reserve(tx, claim, *lease_token, &call, &binding).await?;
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
    pub(crate) async fn run(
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
        crate::app::orchestration::work::execution::check_in_flight_in(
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
        let (result, mut rejected) = match result {
            Outcome::Completed(value) => (value, false),
            Outcome::Rejected(message) if matches!(now, Probe::Search(_) | Probe::File(_) | Probe::Observation(_)) => (message, true),
            _ => return Err(DENIED),
        };
        if !rejected && matches!(now, Probe::Observation(_) | Probe::Copy(_)) {
            let copy = if matches!(now, Probe::Copy(_)) {
                Some(result)
            } else {
                native::browser::bind_observation(&mut binding, &result)?;
                None
            };
            let batch = Batch {
                first: chain.reads.len(),
                queued: [(call, binding)].into(),
            };
            let Progress::Waiting(id) =
                Box::pin(turn.dispatch(&mut tx, parent.lease.inference_id, key, chain, batch, copy))
                    .await?
            else {
                return Err(DENIED);
            };
            store
                .park_tool_in(&mut tx, &parent.lease, id)
                .await
                .map_err(|_| STORAGE)?;
            tx.commit().await.map_err(|_| STORAGE)?;
            if let Probe::Observation(plan) = now {
                native::browser::keep_pending(pool, &plan, id);
            }
            return Ok(None);
        }
        let attachment = match &now {
            Probe::Attachment(plan) => Some(plan.signature()),
            Probe::File(plan) => Some(plan.signature),
            _ => None,
        };
        if matches!(now, Probe::Command(_)) {
            let Context::Work { claim, .. } = &turn.context else {
                return Err(DENIED);
            };
            crate::app::orchestration::work::inference::tool_effects::finish_external(
                &mut tx, claim, &call, &binding, &result,
            )
            .await?;
        }
        let result = if let Probe::Browser(plan) = now {
            let Context::Work { claim, .. } = &turn.context else {
                return Err(DENIED);
            };
            let result = Box::pin(plan.publish(&mut tx, call.operation_id, result)).await?;
            rejected = crate::app::browser::session::Plan::refused(&result);
            crate::app::orchestration::work::inference::tool_effects::finish(&mut tx, claim, &call, &binding, &result).await?;
            result
        } else {
            result
        };
        let first = chain.reads.len();
        let outcome = if rejected { Outcome::Rejected(result) } else { Outcome::Completed(result) };
        chain.record(call, binding, outcome, None)?;
        chain.reads.last_mut().ok_or(STORAGE)?.attachment = attachment;
        turn.trace_tools(&mut tx, &chain.reads[first..]).await?;
        let next = turn.advance(&mut tx, chain, first, key).await?;
        tx.commit().await.map_err(|_| STORAGE)?;
        Ok(Some(Box::new(next)))
    }
}
