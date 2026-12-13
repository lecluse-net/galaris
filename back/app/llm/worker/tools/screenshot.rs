//! Commit the prompt before waiting for Desktop. Never hold a transaction
//! while the participant selects a window or decides whether to share it.
use super::*;
use crate::app::chat::desktop_screen::consent;

const DENIED: InferenceError = InferenceError::Forbidden;
const STORAGE: InferenceError = InferenceError::Storage;

pub(in crate::app::llm::worker) struct Pending {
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
    let id = consent::begin_in(tx, claim, reason).await?;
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
        let Context::Conversation { claim, .. } = &self.turn.context else {
            return Err(DENIED);
        };
        let wait = async {
            let mut beat = tokio::time::interval(WORKER_INTERVAL);
            beat.set_missed_tick_behavior(MissedTickBehavior::Delay);
            let mut poll = tokio::time::interval(Duration::from_millis(500));
            poll.set_missed_tick_behavior(MissedTickBehavior::Delay);
            loop {
                tokio::select! {
                    biased;
                    _=shutdown.cancelled()=>return Err(InferenceError::Cancelled),
                    _=beat.tick()=>{
                        let control=store.heartbeat(&parent.lease).await.map_err(|_|STORAGE)?;
                        if control!=ExecutionControl::Running{return Err(control_failure(control))}
                        check_origin(pool,Some(key),parent,request).await?;
                    }
                    _=poll.tick()=>if let Some(image)=consent::take(pool,claim,self.id,key).await?{return Ok(image)}
                }
            }
        };
        let response = wait.await;
        if response.is_err() {
            sqlx::query("DELETE FROM chat_desktop_screen_requests WHERE id=$1 AND round_id=$2")
                .bind(self.id)
                .bind(claim.round_id)
                .execute(pool)
                .await
                .map_err(|_| STORAGE)?;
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
                consent::publish(&mut tx, claim.agent_id, self.call.operation_id, image).await?,
            ),
            Err(InferenceError::Unavailable(msg @ (consent::DECLINED | consent::EXPIRED))) => {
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
