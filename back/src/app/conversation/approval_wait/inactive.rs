use super::{
    DeepClaim, Encryption, InferenceError, Resolution, Tx, Uuid,
    approval::{self, InactiveStatus},
    resolve::lock_decision_source,
};

/// A retired authorization bound to the exact still-parked source. This type
/// cannot authorize the tool or produce an SDK continuation.
pub(crate) struct ClosedEvidence {
    original: DeepClaim,
    requester: i32,
    room_id: Uuid,
    checkpoint: String,
    status: InactiveStatus,
}

impl ClosedEvidence {
    pub(crate) fn original(&self) -> &DeepClaim {
        &self.original
    }

    pub(crate) fn requester(&self) -> i32 {
        self.requester
    }

    pub(crate) fn room_id(&self) -> Uuid {
        self.room_id
    }

    pub(crate) fn waiting_checkpoint(&self) -> &str {
        &self.checkpoint
    }

    pub(crate) fn status(&self) -> InactiveStatus {
        self.status
    }
}

pub(crate) async fn closed_waiting_evidence(
    db: &mut Tx<'_>,
    encryption: &Encryption,
    room_id: Uuid,
    submission_id: Uuid,
    request_id: Uuid,
) -> Result<Option<ClosedEvidence>, InferenceError> {
    let pending = match lock_decision_source(db, encryption, room_id, submission_id).await {
        Ok(pending) => pending,
        Err(InferenceError::Forbidden | InferenceError::Unavailable(_)) => return Ok(None),
        Err(error) => return Err(error),
    };
    if pending.request_id != request_id
        || pending
            .resolution
            .as_ref()
            .is_some_and(Resolution::approved)
    {
        return Ok(None);
    }
    let Some(proof) = pending.approval_proof else {
        return Ok(None);
    };
    let Some(status) =
        approval::inactive_status(db, encryption, &pending.proposal()?, request_id, proof).await?
    else {
        return Ok(None);
    };
    let checkpoint = super::resume::current_checkpoint(db, submission_id).await?;
    Ok(Some(ClosedEvidence {
        original: pending.claim,
        requester: pending.requester_user_id,
        room_id,
        checkpoint,
        status,
    }))
}
