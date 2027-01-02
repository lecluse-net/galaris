//! One query vector per conversation inference, before acquiring the text
//! provider's permit. Each physical request ranks under its current grants.
use crate::{
    app::{orchestration::round_requests, inference::{
        contracts::{InferenceOrigin, InferenceRequest},
        store::{Claim, ExecutionControl, InferenceStore},
        worker::{WORKER_INTERVAL, check_origin},
    }},
    core::crypto::Encryption,
};
use sqlx::PgPool;
use tokio::time::MissedTickBehavior;
use tokio_util::sync::CancellationToken;
use crate::app::{inference::embedding_router, memory::round_context};

pub(crate) async fn prepare(
    store: &InferenceStore,
    pool: &PgPool,
    encryption: Option<&Encryption>,
    claim: &Claim,
    request: &InferenceRequest,
    shutdown: &CancellationToken,
) -> Option<round_context::Embedding> {
    let InferenceOrigin::Conversation { round_id } = request.origin else {
        return None;
    };
    if request.purpose != "conversation.text" || !claim.authority.has_conversation_inputs() {
        return None;
    }
    let mut tx = pool.begin().await.ok()?;
    let scope = Box::pin(round_requests::authorize_bound_call(
        &mut tx, claim.lease.inference_id, request, &claim.authority, encryption, false,
    )).await.ok()?;
    let user = scope.memory_requester?;
    let (model, query) = round_context::semantic_query(
        &mut tx, scope.agent_id, user, round_id, &request.prompt,
    ).await?;
    if embedding_router::search_profile(&mut tx, user).await.ok()?? != model {
        return None;
    }
    let admission = embedding_router::Accepted::for_file_search(
        &mut tx, encryption, user, scope.agent_id, vec![query],
    ).await.ok()??;
    let mut pending = Box::pin(admission.search_in_worker(pool, shutdown, tx));
    let mut clock = tokio::time::interval(WORKER_INTERVAL);
    clock.set_missed_tick_behavior(MissedTickBehavior::Delay);
    clock.reset();
    let vectors = loop {
        tokio::select! {
            biased;
            _ = shutdown.cancelled() => return None,
            _ = clock.tick() => {
                if store.heartbeat(&claim.lease).await.ok()? != ExecutionControl::Running {
                    return None;
                }
                check_origin(pool, encryption, claim, request).await.ok()?;
            }
            result = &mut pending => break result.ok()?.1,
        }
    };
    Some((model, vectors))
}
