use super::*;
use crate::app::inference::store::InferenceState;

/// The ordinary worker queue owns the child claim. This turn only maintains
/// its parent's lease, after its transaction and provider ticket were closed.
/// A stopped parent is detected by the child's own live source checks.
pub(super) async fn await_nested(
    store: &InferenceStore,
    _pool: &PgPool,
    _key: &Encryption,
    parent: &Claim,
    id: Uuid,
    shutdown: &CancellationToken,
) -> Result<(), InferenceError> {
    let mut clock = tokio::time::interval(WORKER_INTERVAL);
    clock.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            biased;
            _=shutdown.cancelled()=>return Err(InferenceError::Cancelled),
            _=clock.tick()=>{}
        }
        let live = store
            .heartbeat(&parent.lease)
            .await
            .map_err(|_| InferenceError::Forbidden)?;
        if live != ExecutionControl::Running {
            return Err(control_failure(live));
        }
        let (status, _) = store
            .current_result(id)
            .await
            .map_err(|_| InferenceError::Storage)?;
        match status {
            InferenceState::Completed | InferenceState::Failed => return Ok(()),
            InferenceState::Queued | InferenceState::Running => (),
            _ => return Err(InferenceError::Cancelled),
        }
    }
}
