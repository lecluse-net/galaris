use sqlx::Acquire;

use crate::{
    app::services::team_directory::approval::{ApprovalOutcome, ApprovalStatus, HumanDecision},
    core::user::Actor,
};

use super::{
    DirectoryCall, DirectoryRead, Encryption, InferenceError, Pending, PolicyScope, Resolution, Tx,
    Uuid, approval, fail_waiting_approval, load_waiting, lock_text_room,
    resume::current_checkpoint, validate_tape,
};

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct ResolvedDirectoryRead {
    pub(crate) operation_id: Uuid,
    pub(crate) request_id: Uuid,
    pub(crate) call: DirectoryCall,
    pub(crate) outcome: Resolution,
}

/// Bind a human decision to the exact parked source, then let Services write
/// that decision. The model stays fenced until a separately admitted resume.
/// `None` means the parked proof is absent. `Some(false)` means the exact
/// authorization is already closed.
pub(crate) async fn answer_parked_for(
    db: &mut Tx<'_>,
    encryption: &Encryption,
    actor: &Actor,
    agent_id: i32,
    session_id: Uuid,
    submission_id: Uuid,
    request_id: Uuid,
    scope: PolicyScope,
    approved: bool,
    remember: bool,
    read: DirectoryRead,
) -> Result<Option<bool>, InferenceError> {
    if !actor.web_session || actor.role_id.is_none_or(|role| role <= 0) {
        return Err(InferenceError::Forbidden);
    }
    let mut scoped = db.begin().await.map_err(|_| InferenceError::Storage)?;
    let room_id: Option<Uuid> = sqlx::query_scalar(
        "SELECT s.room_id FROM public.deep_sessions s JOIN public.deep_submissions d ON d.session_id = s.id
         WHERE s.id = $1 AND s.agent_id = $2 AND d.id = $3 AND d.state = 'waiting_approval'
           AND s.closed_at IS NULL AND s.driver_code = 'claude_embedded'
           AND s.target#>'{metadata,rust_native_text}' = 'true'::jsonb",
    )
    .bind(session_id)
    .bind(agent_id)
    .bind(submission_id)
    .fetch_optional(&mut *scoped)
    .await
    .map_err(|_| InferenceError::Storage)?;
    let Some(room_id) = room_id else {
        return Ok(None);
    };
    let pending = match lock_decision_source_for(
        &mut scoped,
        encryption,
        room_id,
        submission_id,
        remember.then_some(scope.service_id),
    )
    .await
    {
        Ok(pending) => pending,
        Err(InferenceError::Forbidden | InferenceError::Unavailable(_)) => return Ok(None),
        Err(error) => return Err(error),
    };
    if pending.claim.agent_id != agent_id
        || pending.read != read
        || pending.claim.session_id != session_id
        || pending.request_id != request_id
        || pending.scope() != scope
    {
        return Ok(None);
    }
    let remember = if remember {
        Some(pending.approval_proof.ok_or(InferenceError::Forbidden)?)
    } else {
        None
    };
    let recorded = approval::answer(
        &mut scoped,
        encryption,
        &pending.proposal()?,
        request_id,
        actor,
        approved,
        remember,
    )
    .await?;
    scoped.commit().await.map_err(|_| InferenceError::Storage)?;
    Ok(Some(recorded))
}

/// Consume the exact Services decision and seal the receipt for continuation.
/// Deep keeps its parked state and no physical lease until the resumed SDK
/// transcript can be reconstituted and launched under independent admission.
pub(crate) async fn resolve_waiting(
    db: &mut Tx<'_>,
    encryption: &Encryption,
    room_id: Uuid,
    submission_id: Uuid,
    request_id: Uuid,
) -> Result<Option<ResolvedDirectoryRead>, InferenceError> {
    let mut scoped = db.begin().await.map_err(|_| InferenceError::Storage)?;
    let resolution =
        resolve_in(&mut scoped, encryption, room_id, submission_id, request_id).await?;
    scoped.commit().await.map_err(|_| InferenceError::Storage)?;
    Ok(resolution)
}

async fn resolve_in(
    db: &mut Tx<'_>,
    encryption: &Encryption,
    room_id: Uuid,
    submission_id: Uuid,
    request_id: Uuid,
) -> Result<Option<ResolvedDirectoryRead>, InferenceError> {
    let mut pending = lock_decision_source(db, encryption, room_id, submission_id).await?;
    if pending.request_id != request_id {
        return Err(InferenceError::Forbidden);
    }
    if let Some(prefix) = &pending.list_prefix {
        let tape = pending.tape.as_ref().ok_or(InferenceError::Forbidden)?;
        match validate_tape(
            db,
            encryption,
            &pending.claim,
            pending.requester_user_id,
            pending.read,
            &pending.call,
            tape,
            Some(prefix),
        )
        .await
        {
            Ok(()) => {}
            Err(InferenceError::Forbidden) => {
                close_revoked_prefix(db, encryption, pending).await?;
                return Ok(None);
            }
            Err(error) => return Err(error),
        }
    }
    let proposal = pending.proposal()?;
    let request = match approval::inspect(db, encryption, &proposal, request_id).await {
        Ok(request) => request,
        Err(InferenceError::Forbidden) if pending.approval_proof.is_some() => {
            let proof = pending.approval_proof.ok_or(InferenceError::Forbidden)?;
            let Some(revoked) =
                approval::revoke_stale_remembered(db, encryption, &proposal, request_id, proof)
                    .await?
            else {
                return Err(InferenceError::Forbidden);
            };
            let prior = current_checkpoint(db, submission_id).await?;
            let replacement =
                if matches!(revoked, HumanDecision::Denied) && pending.resolution.is_none() {
                    pending.resolution = Some(Resolution::Denied);
                    Some(pending.seal(encryption)?)
                } else {
                    None
                };
            fail_waiting_approval(
                db,
                &pending.claim,
                &prior,
                room_id,
                pending.requester_user_id,
                "access",
                replacement.as_deref(),
            )
            .await?;
            return Ok(None);
        }
        Err(error) => return Err(error),
    };
    if pending
        .approval_proof
        .is_some_and(|proof| request.proof != Some(proof))
    {
        return Err(InferenceError::Forbidden);
    }
    let outcome = match approval::complete(db, encryption, &proposal, request_id).await? {
        ApprovalOutcome::Completed(content) => Resolution::Approved { content },
        ApprovalOutcome::CompletedMissing if pending.read == DirectoryRead::Members => {
            Resolution::ApprovedMissing
        }
        ApprovalOutcome::CompletedMissing => return Err(InferenceError::Forbidden),
        ApprovalOutcome::Closed => Resolution::Denied,
        ApprovalOutcome::Pending if pending.resolution.is_none() => return Ok(None),
        ApprovalOutcome::Pending => return Err(InferenceError::Forbidden),
    };

    match pending.resolution.as_ref() {
        Some(stored) if *stored == outcome => {}
        Some(_) => return Err(InferenceError::Forbidden),
        None => {
            if outcome.approved() && request.status != ApprovalStatus::Approved {
                return Err(InferenceError::Forbidden);
            }
            pending.resolution = Some(outcome.clone());
            let updated = sqlx::query(
                "UPDATE public.deep_submissions SET encrypted_checkpoint = $3
                 WHERE id = $1 AND session_id = $2 AND state = 'waiting_approval'
                   AND NOT stop_requested AND lease_token IS NULL AND lease_until IS NULL
                   AND response_message_id IS NULL",
            )
            .bind(submission_id)
            .bind(pending.claim.session_id)
            .bind(pending.seal(encryption)?)
            .execute(&mut **db)
            .await
            .map_err(|_| InferenceError::Storage)?;
            if updated.rows_affected() != 1 {
                return Err(InferenceError::Forbidden);
            }
            let call = pending
                .call
                .effect(pending.read, submission_id, pending.operation_id);
            super::accounting::complete(
                db,
                encryption,
                &call,
                match outcome {
                    Resolution::Approved { .. } => super::accounting::DeepToolOutcome::Completed,
                    Resolution::ApprovedMissing => super::accounting::DeepToolOutcome::Failed,
                    Resolution::Denied => super::accounting::DeepToolOutcome::Declined,
                },
            )
            .await?;
        }
    }

    Ok(Some(ResolvedDirectoryRead {
        operation_id: pending.operation_id,
        request_id,
        call: pending.call,
        outcome,
    }))
}

async fn close_revoked_prefix(
    db: &mut Tx<'_>,
    encryption: &Encryption,
    mut pending: Pending,
) -> Result<(), InferenceError> {
    let proposal = pending.proposal()?;
    let request_id = pending.request_id;
    let submission_id = pending.claim.submission_id;
    let previous = current_checkpoint(db, submission_id).await?;
    let mut resolved = None;
    if pending.resolution.is_none() {
        let denied = approval::matches_human_history(
            db,
            encryption,
            &proposal,
            request_id,
            HumanDecision::Denied,
            None,
        )
        .await?;
        approval::invalidate(db, encryption, &proposal, request_id).await?;
        // Keep an already recorded human refusal inspectable after local closure.
        if denied {
            pending.resolution = Some(Resolution::Denied);
            resolved = Some(pending.seal(encryption)?);
        }
    }
    fail_waiting_approval(
        db,
        &pending.claim,
        &previous,
        pending.room_id,
        pending.requester_user_id,
        "access",
        resolved.as_deref(),
    )
    .await
}

pub(super) async fn lock_decision_source(
    db: &mut Tx<'_>,
    encryption: &Encryption,
    room_id: Uuid,
    submission_id: Uuid,
) -> Result<Pending, InferenceError> {
    lock_decision_source_for(db, encryption, room_id, submission_id, None).await
}

async fn lock_decision_source_for(
    db: &mut Tx<'_>,
    encryption: &Encryption,
    room_id: Uuid,
    submission_id: Uuid,
    remember_service: Option<i32>,
) -> Result<Pending, InferenceError> {
    if !lock_text_room(db, room_id).await? {
        return Err(InferenceError::Forbidden);
    }
    let agent_id: i32 = sqlx::query_scalar(
        "SELECT s.agent_id FROM public.deep_sessions s JOIN public.deep_submissions d ON d.session_id = s.id
         WHERE d.id = $1 AND s.room_id = $2 AND s.closed_at IS NULL AND d.state = 'waiting_approval'
           AND s.target#>'{metadata,rust_native_text}' = 'true'::jsonb",
    )
    .bind(submission_id)
    .bind(room_id)
    .fetch_optional(&mut **db)
    .await
    .map_err(|_| InferenceError::Storage)?
    .ok_or(InferenceError::Forbidden)?;
    approval::lock_approval_owner(db, agent_id).await?;
    if let Some(service) = remember_service {
        approval::lock_remember_service(db, service).await?;
    }
    let pending = load_waiting(db, encryption, room_id, submission_id)
        .await?
        .ok_or(InferenceError::Forbidden)?;
    if pending.claim.agent_id != agent_id {
        return Err(InferenceError::Forbidden);
    }
    Ok(pending)
}
