use sqlx::FromRow;

use super::{
    DirectoryRead, Encryption, InferenceError, Pending, PolicyScope, Resolution, Tx, Uuid, Value,
    approval,
};
use crate::app::conversation::inference::{
    deep_input_visible, matches_binding, matches_deep_target,
};
use approval::HumanDecision;

#[derive(FromRow)]
struct SavedSubmission {
    room_id: Uuid,
    requester: i32,
    connection_id: i32,
    service_id: i32,
    message_id: Uuid,
    checkpoint: String,
    admission: Value,
    target: Value,
    state: String,
    lease: Option<Uuid>,
}

/// Verify an historical human decision in the same read snapshot as its
/// service row and viewer scope. This proof grants no execution authority.
pub(crate) async fn history_matches_for(
    db: &mut Tx<'_>,
    encryption: &Encryption,
    agent: i32,
    session: Uuid,
    submission: Uuid,
    request: Uuid,
    scope: PolicyScope,
    decision: HumanDecision,
    read: DirectoryRead,
) -> Result<bool, InferenceError> {
    let Some((saved, pending, resumed)) = verified_submission(
        db, encryption, agent, session, submission, request, scope, read,
    )
    .await?
    else {
        return Ok(false);
    };
    let (decision, completed_content) = match (decision, pending.resolution.as_ref()) {
        (HumanDecision::Completed, Some(Resolution::Approved { content })) => {
            (HumanDecision::Completed, Some(content.as_str()))
        }
        (
            HumanDecision::Completed | HumanDecision::CompletedMissing,
            Some(Resolution::ApprovedMissing),
        ) if read == DirectoryRead::Members => (HumanDecision::CompletedMissing, None),
        (HumanDecision::Denied, Some(Resolution::Denied)) => (decision, None),
        (HumanDecision::Approved | HumanDecision::Denied, None)
            if !resumed && saved.state == "waiting_approval" =>
        {
            (decision, None)
        }
        _ => return Ok(false),
    };
    if !saved.input_visible(db, agent).await? {
        return Ok(false);
    }
    approval::matches_human_history(
        db,
        encryption,
        &pending.proposal()?,
        request,
        decision,
        completed_content,
    )
    .await
}

/// Verify an operator cancellation even after the parked submission wakes and closes.
pub(crate) async fn cancellation_matches_for(
    db: &mut Tx<'_>,
    encryption: &Encryption,
    agent: i32,
    session: Uuid,
    submission: Uuid,
    request: Uuid,
    scope: PolicyScope,
    read: DirectoryRead,
) -> Result<bool, InferenceError> {
    let Some((saved, pending, false)) = verified_submission(
        db, encryption, agent, session, submission, request, scope, read,
    )
    .await?
    else {
        return Ok(false);
    };
    let Some(proof) = pending.approval_proof else {
        return Ok(false);
    };
    if pending.resolution.is_some() || !saved.input_visible(db, agent).await? {
        return Ok(false);
    }
    approval::cancelled_history(db, encryption, &pending.proposal()?, request, proof).await
}

async fn verified_submission(
    db: &mut Tx<'_>,
    encryption: &Encryption,
    agent: i32,
    session: Uuid,
    submission: Uuid,
    request: Uuid,
    scope: PolicyScope,
    read: DirectoryRead,
) -> Result<Option<(SavedSubmission, Pending, bool)>, InferenceError> {
    let saved: Option<SavedSubmission> = sqlx::query_as(
        "SELECT s.room_id,s.requester_user_id AS requester,c.id AS connection_id,c.service_id,d.message_id,
                d.encrypted_checkpoint AS checkpoint,d.inference_admission AS admission,s.target,d.state,d.lease_token AS lease
         FROM public.deep_submissions d
         JOIN public.deep_sessions s ON s.id=d.session_id
         JOIN public.messenger_rooms r ON r.id=s.room_id AND r.deleted_at IS NULL
             AND r.kind='direct' AND r.conversation_type='text'
         JOIN public.connections c ON c.id=r.connection_id AND c.active AND c.agent_id=s.agent_id
         JOIN public.services service ON service.id=c.service_id AND service.code='chat'
         WHERE d.id=$1 AND s.id=$2 AND s.agent_id=$3 AND s.driver_code='claude_embedded'
           AND s.target#>'{metadata,rust_native_text}'='true'::jsonb AND s.native_session IS NULL
           AND NOT s.workspace_bound AND s.workspace_id IS NULL AND d.encrypted_checkpoint IS NOT NULL
           AND ((d.state='waiting_approval' AND d.lease_token IS NULL AND d.lease_until IS NULL
                  AND NOT d.stop_requested AND d.response_message_id IS NULL AND s.closed_at IS NULL)
               OR (d.state='running' AND d.lease_token IS NOT NULL AND d.lease_until IS NOT NULL AND s.closed_at IS NULL)
               OR (d.state IN ('completed','failed','interrupted','cancelled') AND d.lease_token IS NULL AND d.lease_until IS NULL))",
    )
    .bind(submission)
    .bind(session)
    .bind(agent)
    .fetch_optional(&mut **db)
    .await
    .map_err(|_| InferenceError::Storage)?;
    let Some(mut saved) = saved else {
        return Ok(None);
    };
    let Some(lease) = saved.admission["claim"]
        .as_str()
        .and_then(|value| value.parse::<Uuid>().ok())
    else {
        return Ok(None);
    };
    let Some((pending, resumed)) = saved.open(encryption, session, submission, lease) else {
        return Ok(None);
    };
    if pending.claim.agent_id != agent
        || pending.read != read
        || pending.room_id != saved.room_id
        || pending.requester_user_id != saved.requester
        || pending.request_id != request
        || pending.scope() != scope
        || !matches_deep_target(&saved.target, &pending.claim)
        || !matches_binding(
            &saved.admission,
            pending.claim.model_id,
            &pending.claim.model_code,
            pending.claim.reasoning_effort.as_deref(),
            pending.claim.request_limit,
            Some(lease),
        )
    {
        return Ok(None);
    }
    saved.admission["claim"] = serde_json::json!(pending.claim.lease_token);
    Ok(pending
        .matches_admission(&saved.admission)
        .then_some((saved, pending, resumed)))
}

impl SavedSubmission {
    async fn input_visible(&self, db: &mut Tx<'_>, agent: i32) -> Result<bool, InferenceError> {
        deep_input_visible(
            db,
            self.message_id,
            self.room_id,
            self.connection_id,
            self.service_id,
            agent,
            self.requester,
        )
        .await
    }

    fn open(
        &self,
        encryption: &Encryption,
        session: Uuid,
        submission: Uuid,
        claim: Uuid,
    ) -> Option<(Pending, bool)> {
        if claim.is_nil() || self.lease.is_some_and(|lease| lease != claim) {
            return None;
        }
        if self.state != "waiting_approval"
            && let Ok(pending) = Pending::read_with_lease(
                encryption,
                &self.checkpoint,
                session,
                submission,
                Some(claim),
            )
        {
            return (pending.claim.lease_token != claim
                && pending.resolution.is_some()
                && pending.tape.is_some())
            .then_some((pending, true));
        }
        // A settled decision may finish locally because no provider budget
        // remains, leaving the original sealed checkpoint in place.
        if !matches!(
            self.state.as_str(),
            "waiting_approval" | "failed" | "cancelled"
        ) {
            return None;
        }
        let pending = Pending::read(encryption, &self.checkpoint, session, submission).ok()?;
        (pending.claim.lease_token == claim).then_some((pending, false))
    }
}
