//! Commit the prompt before waiting for Desktop. Never hold a transaction
//! while the participant selects a window or decides whether to share it.
use super::*;
use crate::{app::conversation::inference::RoundClaim, core::events::Reply};

type Response<'a, T> = Reply<'a, Result<T, InferenceError>>;

pub(crate) struct Consent {
    pub begin: for<'a, 'db> fn(&'a mut Tx<'db>, &'a RoundClaim, &'a str) -> Response<'a, Uuid>,
    pub cancel: for<'a> fn(&'a PgPool, &'a RoundClaim, Uuid) -> Response<'a, ()>,
    pub take: for<'a> fn(&'a PgPool, &'a RoundClaim, Uuid, &'a Encryption) -> Response<'a, Option<Vec<u8>>>,
    pub publish: for<'a, 'db> fn(&'a mut Tx<'db>, i32, Uuid, Vec<u8>) -> Response<'a, Value>,
    pub declined: &'static str,
    pub expired: &'static str,
}

pub(crate) static CONSENT: std::sync::OnceLock<Consent> = std::sync::OnceLock::new();

fn consent() -> &'static Consent {
    #[cfg(test)]
    crate::bind_domain_adapters();
    CONSENT.get().expect("Desktop consent binding")
}

const DENIED: InferenceError = InferenceError::Forbidden;
const STORAGE: InferenceError = InferenceError::Storage;

pub(crate) struct Pending {
    id: Uuid,
    turn: Turn,
    chain: Chain,
    binding: Binding,
    call: EffectCall,
}

pub(super) async fn prepare(
    tx: &mut Tx<'_>,
    turn: &Turn,
    chain: Chain,
    call: EffectCall,
    binding: Binding,
    key: &Encryption,
) -> Result<Progress, InferenceError> {
    let Context::Conversation { claim, .. } = &turn.context else {
        return Err(DENIED);
    };
    let Some(reason) = call
        .arguments
        .get("reason")
        .and_then(Value::as_str)
        .filter(|_| call.arguments.len() == 1)
    else {
        return Err(InferenceError::InvalidRequest(
            "A screenshot requires a reason.",
        ));
    };
    turn.verify(tx, Some(key)).await?;
    native::verify(tx, &turn.context, &binding, &call).await?;
    let id = (consent().begin)(tx, claim, reason).await?;
    let turn = Turn {
        history: turn.history.clone(),
        allowance: turn.allowance,
        definitions: Vec::new(),
        context: turn.context.clone(),
        chain: turn.chain.clone(),
    };
    Ok(Progress::Screenshot(Box::new(Pending {
        id,
        turn,
        chain,
        binding,
        call,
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
    ) -> Result<Box<Chain>, InferenceError> {
        let key = key.ok_or(DENIED)?;
        let Context::Conversation { claim, .. } = &self.turn.context else {
            return Err(DENIED);
        };
        let wait = async {
            let mut beat = tokio::time::interval(WORKER_INTERVAL);
            beat.set_missed_tick_behavior(MissedTickBehavior::Delay);
            let mut poll = crate::app::signals::DESKTOP_SCREEN.clock(Duration::from_millis(500));
            loop {
                tokio::select! {
                    biased;
                    _=shutdown.cancelled()=>return Err(InferenceError::Cancelled),
                    _=beat.tick()=>{
                        let control=store.heartbeat(&parent.lease).await.map_err(|_|STORAGE)?;
                        if control!=ExecutionControl::Running{return Err(control_failure(control))}
                        check_origin(pool,Some(key),parent,request).await?;
                    }
                    _=poll.tick()=>{
                        poll.after(Duration::from_secs(2));
                        if let Some(image) = (consent().take)(pool, claim, self.id, key).await? {
                            return Ok(image);
                        }
                    }
                }
            }
        };
        let response = wait.await;
        if response.is_err() {
            (consent().cancel)(pool, claim, self.id).await?;
        }
        let mut tx = pool.begin().await.map_err(|_| STORAGE)?;
        store
            .check_tool_lease_in(&mut tx, &parent.lease)
            .await
            .map_err(|_| DENIED)?;
        self.turn.verify(&mut tx, Some(key)).await?;
        native::verify(&mut tx, &self.turn.context, &self.binding, &self.call).await?;
        let outcome = match response {
            Ok(image) => Outcome::Completed(
                (consent().publish)(&mut tx, claim.agent_id, self.call.operation_id, image).await?,
            ),
            Err(InferenceError::Unavailable(msg)) if msg == consent().declined || msg == consent().expired => {
                Outcome::Rejected(json!(msg))
            }
            Err(e) => return Err(e),
        };
        let mut chain = self.chain;
        let first = chain.reads.len();
        chain.record(self.call, self.binding, outcome, None)?;
        self.turn
            .trace_tools(&mut tx, &chain.reads[first..])
            .await?;
        let next = self.turn.advance(&mut tx, chain, first, key).await?;
        tx.commit().await.map_err(|_| STORAGE)?;
        Ok(Box::new(next))
    }
}
