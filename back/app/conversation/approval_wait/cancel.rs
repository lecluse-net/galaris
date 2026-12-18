use super::{
    DirectoryRead, Encryption, InferenceError, PolicyScope, Tx, Uuid, approval, load_waiting,
    resolve::lock_decision_source,
};
use crate::core::user::Actor;

/// Stop the authorization itself. The Deep worker closes its wait after the
/// committed invalidation, without starting an effect or a provider run.
pub(crate) async fn cancel_parked_for(
    db: &mut Tx<'_>,
    encryption: &Encryption,
    actor: &Actor,
    agent_id: i32,
    session_id: Uuid,
    submission_id: Uuid,
    request_id: Uuid,
    scope: PolicyScope,
    read: DirectoryRead,
) -> Result<Option<bool>, InferenceError> {
    let room: Option<Uuid> = sqlx::query_scalar(
        "SELECT s.room_id FROM public.deep_sessions s JOIN public.deep_submissions d ON d.session_id=s.id
         WHERE s.id=$1 AND d.id=$2 AND s.agent_id=$3 AND s.closed_at IS NULL
           AND s.target#>'{metadata,rust_native_text}'='true'::jsonb AND s.driver_code='claude_embedded'
           AND d.state='waiting_approval'",
    )
    .bind(session_id)
    .bind(submission_id)
    .bind(agent_id)
    .fetch_optional(&mut **db)
    .await
    .map_err(|_| InferenceError::Storage)?;
    let Some(room) = room else {
        return Ok(None);
    };
    let pending = match lock_decision_source(db, encryption, room, submission_id).await {
        Ok(pending) => pending,
        Err(InferenceError::Forbidden | InferenceError::Unavailable(_)) => return Ok(None),
        Err(error) => return Err(error),
    };
    if pending.claim.agent_id != agent_id
        || pending.claim.session_id != session_id
        || pending.request_id != request_id
        || pending.scope() != scope
        || pending.read != read
    {
        return Ok(None);
    }
    let Some(proof) = pending.approval_proof else {
        return Ok(None);
    };
    if pending.resolution.is_some() {
        return Ok(Some(false));
    }
    approval::cancel_unconsumed(
        db,
        encryption,
        &pending.proposal()?,
        request_id,
        proof,
        actor,
    )
    .await
    .map(Some)
}

/// Cancel the exact local wait using the room lock already held by Chat.
/// Service invalidation checks the outstanding request before Conversation
/// closes the parked submission. The sealed checkpoint remains as evidence.
pub(crate) async fn cancel_waiting(
    db: &mut Tx<'_>,
    encryption: &Encryption,
    room_id: Uuid,
    submission_id: Uuid,
) -> Result<bool, InferenceError> {
    let Some(pending) = load_waiting(db, encryption, room_id, submission_id).await? else {
        return Ok(false);
    };
    // A validated local resolution already owns the immutable Service receipt.
    // Stop can still prevent the next provider turn while this submission is parked.
    if pending.resolution.is_none() {
        approval::invalidate(db, encryption, &pending.proposal()?, pending.request_id).await?;
    }
    let updated = sqlx::query(
        "UPDATE public.deep_submissions SET state = 'cancelled'
         WHERE id = $1 AND session_id = $2 AND state = 'waiting_approval'
           AND lease_token IS NULL AND lease_until IS NULL AND NOT stop_requested
           AND response_message_id IS NULL",
    )
    .bind(submission_id)
    .bind(pending.claim.session_id)
    .execute(&mut **db)
    .await
    .map_err(|_| InferenceError::Storage)?;
    if updated.rows_affected() != 1 {
        return Err(InferenceError::Forbidden);
    }
    super::accounting::reject_pending(db, submission_id).await?;
    Ok(true)
}
