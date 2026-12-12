use crate::app::{
    harness::claude::{ToolContinuation, ToolDecision},
    harness::contracts::AIResult,
    services::team_directory::approval::{ApprovalOutcome, ApprovalStatus},
};

use super::super::deep_tools::{directory_receipt_visible, member_receipt_visible};
use super::{
    DeepClaim, DirectoryRead, Encryption, InferenceError, Pending, Resolution, Tx, Uuid, approval,
    authorize_deep, lock_native_room, resolve::lock_decision_source, resolve_waiting,
    validate_tape,
};

/// A durable resolved approval and its protected SDK input. Fields stay
/// private so the scheduler can only rebind them to a new exact lease.
pub(crate) struct ResumeEvidence {
    pending: Pending,
    waiting_checkpoint: String,
}

impl ResumeEvidence {
    pub(crate) fn original(&self) -> &DeepClaim {
        &self.pending.claim
    }

    pub(crate) fn requester(&self) -> i32 {
        self.pending.requester_user_id
    }

    pub(crate) fn room_id(&self) -> Uuid {
        self.pending.room_id
    }

    pub(crate) fn waiting_checkpoint(&self) -> &str {
        &self.waiting_checkpoint
    }

    pub(crate) fn seal_running(
        &self,
        encryption: &Encryption,
        claim: &DeepClaim,
    ) -> Result<String, InferenceError> {
        require_successor(&self.pending, claim)?;
        self.pending
            .seal_with_lease(encryption, Some(claim.lease_token))
    }
}

/// Resolve the parked effect while the room and submission locks are held.
/// A worker needs both this exact checkpoint and a new lease to call Claude.
pub(crate) async fn prepare_resume(
    db: &mut Tx<'_>,
    encryption: &Encryption,
    room_id: Uuid,
    submission_id: Uuid,
    request_id: Uuid,
) -> Result<Option<ResumeEvidence>, InferenceError> {
    let first = lock_decision_source(db, encryption, room_id, submission_id).await?;
    if first.request_id != request_id {
        return Err(InferenceError::Forbidden);
    }
    let Some(tape) = &first.tape else {
        return Ok(None);
    };
    if first.list_prefix.is_none() {
        validate_tape(
            db,
            encryption,
            &first.claim,
            first.requester_user_id,
            first.read,
            &first.call,
            tape,
            None,
        )
        .await?;
    }
    if resolve_waiting(db, encryption, room_id, submission_id, request_id)
        .await?
        .is_none()
    {
        return Ok(None);
    }
    let waiting_checkpoint = current_checkpoint(db, submission_id).await?;
    let pending = Pending::read(
        encryption,
        &waiting_checkpoint,
        first.claim.session_id,
        submission_id,
    )?;
    if pending.claim != first.claim
        || pending.read != first.read
        || pending.list_prefix != first.list_prefix
        || pending.operation_id != first.operation_id
        || pending.request_id != request_id
        || pending.call != first.call
    {
        return Err(InferenceError::Forbidden);
    }
    materialize(&pending)?;
    Ok(Some(ResumeEvidence {
        pending,
        waiting_checkpoint,
    }))
}

/// Read the typed continuation only for a currently active successor.
pub(crate) async fn open_resume(
    db: &mut Tx<'_>,
    encryption: &Encryption,
    claim: &DeepClaim,
) -> Result<ToolContinuation, InferenceError> {
    let room_id = lock_native_room(db, claim).await?;
    lock_resume_owner(db, claim).await?;
    let authority = authorize_deep(db, claim, Some(encryption)).await?;
    if room_id != authority.room_id {
        return Err(InferenceError::Forbidden);
    }
    let pending =
        bound_resolution(db, encryption, claim, room_id, authority.requester_user_id).await?;
    let active: bool = sqlx::query_scalar("SELECT clock_timestamp() < $1::timestamptz")
        .bind(authority.lease_until)
        .fetch_one(&mut **db)
        .await
        .map_err(|_| InferenceError::Storage)?;
    if !active {
        return Err(InferenceError::Forbidden);
    }
    materialize(&pending)
}

pub(in super::super) async fn lock_resume_owner(
    db: &mut Tx<'_>,
    claim: &DeepClaim,
) -> Result<(), InferenceError> {
    approval::lock_approval_owner(db, claim.agent_id).await
}

/// Projection already locked the room and certified completion within the
/// exact lease. Validate the resolved source without renewing the lease or
/// treating a historical tool receipt as a new invocation.
pub(in super::super) async fn verify_terminal_resume(
    db: &mut Tx<'_>,
    encryption: &Encryption,
    claim: &DeepClaim,
    room_id: Uuid,
    requester: Option<i32>,
    result: &AIResult,
) -> Result<bool, InferenceError> {
    if result.usage.tool_calls != 0
        || !result.tools_used.is_empty()
        || result
            .messages
            .iter()
            .any(|message| message.tool_name.is_some())
    {
        return Err(InferenceError::Forbidden);
    }
    bound_resolution(db, encryption, claim, room_id, requester).await?;
    Ok(true)
}

async fn bound_resolution(
    db: &mut Tx<'_>,
    encryption: &Encryption,
    claim: &DeepClaim,
    room_id: Uuid,
    requester: Option<i32>,
) -> Result<Pending, InferenceError> {
    let checkpoint = current_checkpoint(db, claim.submission_id).await?;
    let pending = Pending::read_with_lease(
        encryption,
        &checkpoint,
        claim.session_id,
        claim.submission_id,
        Some(claim.lease_token),
    )?;
    require_successor(&pending, claim)?;
    if room_id != pending.room_id || requester != Some(pending.requester_user_id) {
        return Err(InferenceError::Forbidden);
    }
    let tape = pending.tape.as_ref().ok_or(InferenceError::Forbidden)?;
    validate_tape(
        db,
        encryption,
        claim,
        pending.requester_user_id,
        pending.read,
        &pending.call,
        tape,
        pending.list_prefix.as_ref(),
    )
    .await?;
    verify_receipt(db, encryption, &pending).await?;
    Ok(pending)
}

async fn verify_receipt(
    db: &mut Tx<'_>,
    encryption: &Encryption,
    pending: &Pending,
) -> Result<(), InferenceError> {
    let proposal = pending.proposal()?;
    let request = approval::inspect(db, encryption, &proposal, pending.request_id).await?;
    if pending
        .approval_proof
        .is_some_and(|proof| request.proof != Some(proof))
    {
        return Err(InferenceError::Forbidden);
    }
    match (pending.resolution.as_ref(), request.status) {
        (Some(Resolution::Approved { content }), ApprovalStatus::Completed) => {
            match approval::complete(db, encryption, &proposal, pending.request_id).await? {
                ApprovalOutcome::Completed(receipt) if receipt == *content => match pending.read {
                    DirectoryRead::List => directory_receipt_visible(db, &receipt).await?,
                    DirectoryRead::Members => {
                        member_receipt_visible(db, &pending.call.arguments, &receipt).await?
                    }
                    DirectoryRead::Agents => {
                        crate::app::agent::directory::receipt_visible(
                            db,
                            &pending.call.arguments,
                            &receipt,
                        )
                        .await?
                    }
                }
                .then_some(())
                .ok_or(InferenceError::Forbidden),
                _ => Err(InferenceError::Forbidden),
            }
        }
        (Some(Resolution::ApprovedMissing), ApprovalStatus::Completed)
            if pending.read == DirectoryRead::Members =>
        {
            match approval::complete(db, encryption, &proposal, pending.request_id).await? {
                ApprovalOutcome::CompletedMissing => Ok(()),
                _ => Err(InferenceError::Forbidden),
            }
        }
        (Some(Resolution::Denied), ApprovalStatus::Closed) => Ok(()),
        _ => Err(InferenceError::Forbidden),
    }
}

fn materialize(pending: &Pending) -> Result<ToolContinuation, InferenceError> {
    let tape = pending.tape.as_ref().ok_or(InferenceError::Forbidden)?;
    let decision = match pending
        .resolution
        .as_ref()
        .ok_or(InferenceError::Forbidden)?
    {
        Resolution::Approved { content } => ToolDecision::Approved(content),
        Resolution::ApprovedMissing => ToolDecision::TeamNotFound,
        Resolution::Denied => ToolDecision::Denied,
    };
    tape.resolve(&pending.call.provider_id, &pending.call.arguments, decision)
}

fn require_successor(pending: &Pending, claim: &DeepClaim) -> Result<(), InferenceError> {
    let mut expected = pending.claim.clone();
    expected.lease_token = claim.lease_token;
    if *claim != expected
        || claim.lease_token.is_nil()
        || claim.lease_token == pending.claim.lease_token
    {
        return Err(InferenceError::Forbidden);
    }
    Ok(())
}

pub(super) async fn current_checkpoint(
    db: &mut Tx<'_>,
    submission_id: Uuid,
) -> Result<String, InferenceError> {
    let checkpoint: Option<String> = sqlx::query_scalar(
        "SELECT encrypted_checkpoint FROM public.deep_submissions WHERE id = $1 FOR SHARE",
    )
    .bind(submission_id)
    .fetch_one(&mut **db)
    .await
    .map_err(|_| InferenceError::Storage)?;
    checkpoint.ok_or(InferenceError::Forbidden)
}
