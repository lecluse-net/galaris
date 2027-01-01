//! A private SDK callback represents one already attested physical tool call.
//! The worker owns dispatch and durable effects. The SDK owns the next model turn.
use super::*;
const DENIED: InferenceError = InferenceError::Forbidden;
const STORAGE: InferenceError = InferenceError::Storage;

/// Both direct and approval-bound SDK calls settle the same physical tool.
pub(crate) async fn complete(
    tx: &mut Tx<'_>,
    claim: &crate::app::orchestration::work::inference::WorkClaim,
    receipt: &Read,
) -> Result<(), InferenceError> {
    native::console::work::complete(tx, &receipt.call, receipt.rejected).await?;
    if receipt.rejected {
        Box::pin(incident::capture(
            tx,
            receipt.call.turn_id,
            claim.agent_id,
            claim.run_id,
            claim.driver.code(),
            std::slice::from_ref(receipt),
        )).await;
    }
    Ok(())
}

pub(crate) async fn execute(
    pool: &PgPool,
    mut tx: Tx<'static>,
    context: Context,
    parent: &Claim,
    request: &InferenceRequest,
    key: &Encryption,
    shutdown: &CancellationToken,
    call: EffectCall,
    binding: Binding,
    reads: Vec<Read>,
) -> Result<(), InferenceError> {
    let Context::Work { claim, .. } = &context else { return Err(DENIED) };
    if claim.driver != crate::app::orchestration::work::inference::WorkDriver::ClaudeEmbedded || !parent.authority.manual_driver {
        return Err(DENIED);
    }
    let inference = parent.lease.inference_id;
    crate::app::orchestration::work::execution::check_in_flight_in(&mut tx, inference, request, &parent.authority).await?;
    let mut journal = EffectJournal::new(claim.run_id).map_err(|_| DENIED)?;
    journal.prepare(call.clone()).map_err(|_| DENIED)?;
    let first = reads.len();
    let chain = Chain {
        journal,
        wire: ToolTurn::default(),
        remaining: Queue::new(),
        bytes: serde_json::to_vec(&reads).map_err(|_| STORAGE)?.len(),
        reads,
        sensitive: Vec::new(),
    };
    let turn = Turn {
        history: request.history.clone(),
        context,
        definitions: Vec::new(),
        allowance: first + 1,
        chain: chain.clone(),
    };
    let store = InferenceStore::new(pool.clone());
    let id = call.turn_id;
    let batch = Batch { first, queued: [(call, binding)].into() };
    let key = Some(key);
    let progress = Box::pin(turn.execute_batch(&store, &mut tx, id, inference, key, chain, batch)).await?;
    match progress {
        Progress::Continue(_) => return tx.commit().await.map_err(|_| STORAGE),
        Progress::ServiceSkill(_, pending) => {
            let pool = pool.clone();
            return tokio::spawn(async move { pending.commit(tx, &pool).await }).await.map_err(|_| STORAGE)?;
        }
        #[cfg(target_os = "linux")]
        Progress::File(_, pending) => {
            return tokio::spawn(async move {
                pending.publish().await?;
                tx.commit().await.map_err(|_| STORAGE)
            }).await.map_err(|_| STORAGE)?;
        }
        Progress::Children(id) | Progress::Input(id) => {
            // Commit the attested effect and its wait together before
            // stopping the SDK. Only Work may start a new attempt.
            if matches!(progress, Progress::Input(_)) {
                store.park_input_in(&mut tx, &parent.lease, id).await
            } else {
                store.park_children_in(&mut tx, &parent.lease, id).await
            }
            .map_err(|_| STORAGE)?;
            tx.commit().await.map_err(|_| STORAGE)?;
            shutdown.cancel();
            return Err(InferenceError::Cancelled);
        }
        Progress::Question(id) => {
            store.park_question_in(&mut tx, &parent.lease, id).await.map_err(|_| STORAGE)?;
            if !crate::app::work::questions::park(&mut tx, inference, id).await.map_err(|_| STORAGE)? {
                return Err(DENIED);
            }
            tx.commit().await.map_err(|_| STORAGE)?;
            shutdown.cancel();
            return Err(InferenceError::Cancelled);
        }
        Progress::Waiting(_) => return Err(DENIED),
        _ => (),
    }
    tx.commit().await.map_err(|_| STORAGE)?;
    match progress {
        Progress::Probe(job) => {
            Box::pin(job.run(&store, pool, key, parent, request, shutdown)).await?.ok_or(DENIED)?;
        }
        Progress::Deferred(job) => {
            Box::pin(job.run(&store, pool, key, parent, request, shutdown)).await?;
        }
        Progress::Mail(job) => {
            Box::pin(job.run(&store, pool, key, parent, request, shutdown)).await?;
        }
        #[cfg(target_os = "linux")]
        Progress::Media(job) => {
            Box::pin(job.run(&store, pool, key, parent, request, shutdown)).await?;
        }
        #[cfg(target_os = "linux")]
        Progress::Screenshot(job) => {
            Box::pin(job.run(&store, pool, key, parent, request, shutdown)).await?;
        }
        Progress::Process(job) => {
            Box::pin(job.run(&store, pool, key, parent, shutdown)).await?;
        }
        Progress::Summary(job) => {
            Box::pin(job.run(&store, pool, key, parent, shutdown)).await?;
        }
        _ => return Err(DENIED),
    }
    Ok(())
}
