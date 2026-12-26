//! Release model capacity before embedding a memory query. Reopen and verify
//! the lease and every preceding receipt before publishing the local ranking.
use super::*;
use native::memory_search;

const STORAGE: InferenceError = InferenceError::Storage;


impl PendingBatch {
    pub(super) async fn check(
        &self,
        tx: &mut Tx<'_>,
        parent: &Claim,
        request: &InferenceRequest,
        key: &Encryption,
    ) -> Result<(), InferenceError> {
        let id = parent.lease.inference_id;
        match &self.turn.context {
            Context::Work { .. } => {
                work::execution::check_in_flight_in(tx, id, request, &parent.authority).await?;
            }
            Context::Conversation { .. } | Context::Deep { .. } => {
                // This is a continuation of the paid turn. Recheck its exact
                // directory without charging a new generation to the round.
                let scope = Box::pin(conversation::execution::authorize_bound_call(
                    tx,
                    id,
                    request,
                    &parent.authority,
                    Some(key),
                    false,
                ))
                .await?;
                let same = match (&self.turn.context, scope.directory) {
                    (
                        Context::Conversation { claim, requester, .. },
                        Some(Context::Conversation {
                            terminal_at: None,
                            claim: live,
                            requester: user,
                        }),
                    ) => &live == claim && user == *requester,
                    (
                        Context::Deep { claim, requester, .. },
                        Some(Context::Deep {
                            terminal_at: None,
                            key: None,
                            claim: live,
                            requester: user,
                        }),
                    ) => &live == claim && user == *requester,
                    _ => false,
                };
                if !same {
                    return Err(InferenceError::Forbidden);
                }
            }
        }
        self.turn.verify(tx, Some(key)).await
    }

    pub(in crate::app::llm::worker) async fn search(
        self: Box<Self>,
        store: &InferenceStore,
        pool: &PgPool,
        key: Option<&Encryption>,
        parent: &Claim,
        request: &InferenceRequest,
        shutdown: &CancellationToken,
    ) -> Result<Box<Chain>, InferenceError> {
        let key = key.ok_or(InferenceError::Forbidden)?;
        let mut tx = pool.begin().await.map_err(|_| STORAGE)?;
        self.check(&mut tx, parent, request, key).await?;
        let prepared = Box::pin(memory_search::prepare(
            &mut tx,
            &self.turn.context,
            &self.batch.queued,
            key,
        ))
        .await?;
        let mut response = None;
        if let Some((queries, admission)) = prepared {
            let mut clock = tokio::time::interval(WORKER_INTERVAL);
            clock.set_missed_tick_behavior(MissedTickBehavior::Delay);
            clock.reset();
            let mut pending = Box::pin(admission.search_in_worker(pool, shutdown, tx));
            loop {
                tokio::select! {
                    biased;
                    _=shutdown.cancelled()=>return Err(InferenceError::Cancelled),
                    _=clock.tick()=>{
                        let control=store.heartbeat(&parent.lease).await.map_err(|_|STORAGE)?;
                        if control!=ExecutionControl::Running{return Err(control_failure(control))}
                        check_origin(pool,Some(key),parent,request).await?;
                    }
                    result=&mut pending=>{
                        match result {
                            Ok((_,vectors))=>response=Some((queries,vectors)),
                            Err(error) if matches!(error.status().as_u16(),502|503)=>(),
                            Err(_)=>return Err(STORAGE),
                        }
                        break;
                    }
                }
            }
            tx = pool.begin().await.map_err(|_| STORAGE)?;
            self.check(&mut tx, parent, request, key).await?;
        }
        let Self {
            turn,
            mut chain,
            batch,
        } = *self;
        let first = chain.reads.len();
        for (call, binding) in batch.queued {
            let evidence = response
                .as_ref()
                .and_then(|(queries, rows)| queries.evidence(&call, rows));
            if let Some(proof) = &evidence {
                chain.bytes = chain
                    .bytes
                    .saturating_add(serde_json::to_vec(proof).map_err(|_| STORAGE)?.len());
                if chain.bytes > MAX_TRANSCRIPT_BYTES {
                    return Err(InferenceError::BudgetExhausted);
                }
            }
            let outcome = match &evidence {
                Some(proof) => Outcome::Completed(
                    Box::pin(proof.read(&mut tx, &turn.context, &binding, &call)).await?,
                ),
                None => {
                    Box::pin(native::invoke_with_approval(
                        &mut tx,
                        &turn.context,
                        &binding,
                        &call,
                        key,
                    ))
                    .await?
                }
            };
            chain.record(call, binding, outcome, None)?;
            chain.reads.last_mut().ok_or(STORAGE)?.memory_query = evidence;
        }
        turn.trace_tools(&mut tx, &chain.reads[first..]).await?;
        let next = turn.advance(&mut tx, chain, first, key).await?;
        tx.commit().await.map_err(|_| STORAGE)?;
        Ok(Box::new(next))
    }
}
