//! Work reads release provider capacity and the database transaction before
//! IMAP/SMTP. A late reply cannot advance a cancelled or revoked Work.
use super::*;
use crate::{app::services::native_capabilities::mail::Read as Mail, bridge::mail::agent::Plan};

const STORAGE: InferenceError = InferenceError::Storage;
const DENIED: InferenceError = InferenceError::Forbidden;
pub(crate) struct Pending {
    direct: Option<crate::bridge::mail::agent::Direct>,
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
    let plan = match Box::pin(native::mail_plan(tx, &turn.context, &binding, &call, key)).await {
        Ok(plan) => plan,
        Err(error) if call.policy == EffectPolicy::Read => {
            return turn.reject_preparation(tx, key, chain, call, binding, error).await;
        }
        Err(error) => return Err(error),
    };
    if call.policy == EffectPolicy::NonIdempotent {
        if plan.pending() {
            return Err(DENIED);
        }
        crate::app::orchestration::work::inference::tool_effects::reserve(tx, claim, *lease_token, &call, &binding).await?;
    }
    if plan.pending() {
        let mut chain = chain;
        let first = chain.reads.len();
        chain.record(
            call,
            binding,
            Outcome::Rejected(Value::String(native::REQUIRES_PROCESSING.into())),
            None,
        )?;
        turn.trace_tools(tx, &chain.reads[first..]).await?;
        return turn
            .advance(tx, chain, first, key)
            .await
            .map(Progress::Continue);
    }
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
    Ok(Progress::Mail(Box::new(Pending {
        direct: if plan.requires_source() {
            None
        } else {
            plan.direct(tx).await?
        },
        turn,
        chain,
        binding,
        call,
        plan,
    })))
}

impl Pending {
    async fn check(
        &self,
        tx: &mut Tx<'_>,
        parent: &Claim,
        request: &InferenceRequest,
        key: &Encryption,
    ) -> Result<(), InferenceError> {
        crate::app::orchestration::work::execution::check_in_flight_in(
            tx,
            parent.lease.inference_id,
            request,
            &parent.authority,
        )
        .await?;
        self.turn.verify(tx, Some(key)).await?;
        let current =
            native::mail_plan(tx, &self.turn.context, &self.binding, &self.call, key).await?;
        if current != self.plan {
            return Err(DENIED);
        }
        Ok(())
    }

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
        let mut clock = tokio::time::interval(WORKER_INTERVAL);
        clock.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut folders = None;
        let mut check_source = self.plan.requires_source();
        let mut archive: Option<(crate::bridge::mail::agent::Archive, Value)> = None;
        let result = loop {
            let value = {
                let pending = async {
                    if let Some((sent, result)) = archive.take() {
                        Some(sent.save(result).await)
                    } else if check_source {
                        self.plan.verify_source().await.ok().map(|_| Value::Null)
                    } else if let Some(submission) = self.direct.take() {
                        submission.execute(pool).await
                    } else if let Some(items) = folders.take() {
                        self.plan.status(items).await
                    } else {
                        self.plan.execute().await
                    }
                };
                tokio::pin!(pending);
                loop {
                    tokio::select! {
                        biased;
                        _=shutdown.cancelled()=>return Err(InferenceError::Cancelled),
                        _=clock.tick()=>{
                            let control=store.heartbeat(&parent.lease).await.map_err(|_|STORAGE)?;
                            if control!=ExecutionControl::Running{return Err(control_failure(control))}
                            check_origin(pool,Some(key),parent,request).await?;
                        }
                        value=&mut pending=>break value,
                    }
                }
            };
            if check_source {
                value.ok_or(DENIED)?;
                let mut tx = pool.begin().await.map_err(|_| STORAGE)?;
                self.check(&mut tx, parent, request, key).await?;
                self.direct = Some(self.plan.direct(&mut tx).await?.ok_or(DENIED)?);
                tx.commit().await.map_err(|_| STORAGE)?;
                check_source = false;
                continue;
            }
            if self.call.tool_name == Mail::Status.tool().name
                && value.as_ref().is_some_and(Value::is_array)
            {
                let mut tx = pool.begin().await.map_err(|_| STORAGE)?;
                self.check(&mut tx, parent, request, key).await?;
                tx.commit().await.map_err(|_| STORAGE)?;
                folders = value;
                continue;
            }
            if value
                .as_ref()
                .is_some_and(crate::bridge::mail::agent::Archive::needed)
                && let Some(sent) = self.plan.archive()
            {
                let mut tx = pool.begin().await.map_err(|_| STORAGE)?;
                self.check(&mut tx, parent, request, key).await?;
                tx.commit().await.map_err(|_| STORAGE)?;
                archive = Some((sent, value.ok_or(DENIED)?));
                continue;
            }
            break value;
        };
        let mut tx = pool.begin().await.map_err(|_| STORAGE)?;
        self.check(&mut tx, parent, request, key).await?;
        let result = result.ok_or(InferenceError::Unavailable("Mail provider unavailable."))?;
        if self.call.policy == EffectPolicy::NonIdempotent {
            let Context::Work { claim, .. } = &self.turn.context else {
                return Err(DENIED);
            };
            crate::app::orchestration::work::inference::tool_effects::finish(
                &mut tx,
                claim,
                &self.call,
                &self.binding,
                &result,
            )
            .await?;
        }
        self.plan
            .record(&mut tx, &result)
            .await
            .map_err(|_| STORAGE)?;
        let first = self.chain.reads.len();
        let mut chain = self.chain;
        chain.record(self.call, self.binding, Outcome::Completed(result), None)?;
        self.turn
            .trace_tools(&mut tx, &chain.reads[first..])
            .await?;
        let chain = self.turn.advance(&mut tx, chain, first, key).await?;
        tx.commit().await.map_err(|_| STORAGE)?;
        Ok(Box::new(chain))
    }
}
