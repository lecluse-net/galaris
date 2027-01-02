use super::{
    ApprovalProof, ApprovalStatus, DirectoryApprovalProposal, Encryption, HumanDecision,
    InferenceError, Owner, PolicyMode, Tx, Uuid, fingerprint_bytes, lock_internal_execute,
    locked_row, snapshot, storage,
};

/// Serialize with Services administration, including insertion of a new local rule.
pub(crate) async fn lock_remember_service(
    db: &mut Tx<'_>,
    service_id: i32,
) -> Result<(), InferenceError> {
    lock_internal_execute(db).await?;
    if !crate::app::connection::capabilities::lock_service(db, service_id)
        .await
        .map_err(storage)?
    {
        return Err(InferenceError::Forbidden);
    }
    Ok(())
}

// Delegated SMTP review and access to a shared mailbox grant only the
// submitted action. Neither conveys authority over another owner's policy.
pub(super) async fn supports_remember(
    db: &mut Tx<'_>,
    proposal: &DirectoryApprovalProposal,
) -> Result<bool, InferenceError> {
    if matches!(proposal.arguments, super::DirectoryApprovalInput::Connected(..)) {
        // A shared adapter name must never become an account-wide allow.
        return Ok(false);
    }
    let super::DirectoryApprovalInput::Mail(mail) = &proposal.arguments else {
        return Ok(true);
    };
    if mail.delegate().is_some() {
        return Ok(false);
    }
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM public.connections
          WHERE id=$1 AND service_id=$2 AND agent_id=$3 AND active FOR SHARE)",
    )
    .bind(proposal.scope.connection_id)
    .bind(proposal.scope.service_id)
    .bind(proposal.agent_id)
    .fetch_one(&mut **db)
    .await
    .map_err(storage)
}

/// Verify the same operation, account, owner and service-specific inputs
/// that the decision and subsequent dispatch will verify.
pub(crate) async fn can_remember(
    db: &mut Tx<'_>,
    encryption: &Encryption,
    proposal: &DirectoryApprovalProposal,
    request: Uuid,
    proof: ApprovalProof,
) -> Result<bool, InferenceError> {
    if !supports_remember(db, proposal).await? {
        return Ok(false);
    }
    let current = match Box::pin(snapshot(db, encryption, proposal)).await {
        Ok(current) if current.mode == PolicyMode::Ask => current,
        Ok(_) | Err(InferenceError::Forbidden) => return Ok(false),
        Err(error) => return Err(error),
    };
    let Some(row) = locked_row(db, proposal, &current, Some(request)).await? else {
        return Ok(false);
    };
    if row.remember_configuration_fingerprint.as_deref() != Some(&current.remember_fingerprint) {
        return Ok(false);
    }
    match row.request(encryption, proposal, &current) {
        Ok(held) => Ok(held.status == ApprovalStatus::Pending && held.proof == Some(proof)),
        Err(InferenceError::Forbidden) => Ok(false),
        Err(error) => Err(error),
    }
}

// The operation key binds the original run, account and operation. Check
// the signed arguments as well, even when returning a refusal without data.
async fn unconsumed(
    db: &mut Tx<'_>,
    encryption: &Encryption,
    proposal: &DirectoryApprovalProposal,
    request: Uuid,
) -> Result<Option<(i32, i32, String, bool)>, InferenceError> {
    let identity = proposal.identity(encryption)?;
    sqlx::query_as(
        "SELECT approver_user_id,policy_version,configuration_fingerprint,status='approved'
         FROM public.service_action_authorizations
         WHERE id=$1 AND operation_key=$2 AND agent_id=$3 AND context_key=$4 AND fingerprint=$5
           AND (service_id=$6 OR service_id IS NULL) AND (connection_id=$7 OR connection_id IS NULL)
           AND source='mcp' AND runtime='internal' AND capability_kind='tool' AND capability_name=$8
           AND runtime_grant_id IS NULL AND runtime_grant_ref IS NULL AND runtime_permission_id IS NULL
           AND NOT dispatch_expected AND policy_source='connection' AND decision_source='human'
           AND decided_at IS NOT NULL AND (expires_at IS NULL OR decided_at<expires_at)
           AND claimed_at IS NULL AND dispatch_claimed_at IS NULL AND encrypted_receipt IS NULL
           AND ((status='approved' AND mode='enabled' AND finished_at IS NULL)
                OR (status='denied' AND mode='disabled' AND finished_at IS NOT NULL)) FOR UPDATE",
    )
    .bind(request)
    .bind(&identity.operation_key)
    .bind(proposal.agent_id)
    .bind(&identity.context_key)
    .bind(fingerprint_bytes(encryption, &identity.arguments))
    .bind(proposal.scope.service_id)
    .bind(proposal.scope.connection_id)
    .bind(proposal.read().name())
    .fetch_optional(&mut **db)
    .await
    .map_err(storage)
}

/// Only the decision for the exact sealed operation can justify a change
/// in the Work's available tools. This is never an execution grant.
pub(crate) async fn remembered_work_choice(
    db: &mut Tx<'_>,
    encryption: &Encryption,
    proposal: &DirectoryApprovalProposal,
    request: Uuid,
) -> Result<Option<bool>, InferenceError> {
    let super::ApprovalContext::Work {
        requester_user_id, ..
    } = proposal.context
    else {
        return Ok(None);
    };
    Ok(match unconsumed(db, encryption, proposal, request).await? {
        Some((reviewer, _, _, allowed)) if reviewer == requester_user_id => Some(allowed),
        _ => None,
    })
}

/// A live-account check already rejected this proposal. Only the authenticated
/// original parked proof may close an unconsumed remembered decision.
pub(crate) async fn revoke_stale_remembered(
    db: &mut Tx<'_>,
    encryption: &Encryption,
    proposal: &DirectoryApprovalProposal,
    request: Uuid,
    proof: ApprovalProof,
) -> Result<Option<HumanDecision>, InferenceError> {
    let row = unconsumed(db, encryption, proposal, request).await?;
    let Some((user_id, authorization_version, original, approved)) = row else {
        return Ok(None);
    };
    if ApprovalProof::new(
        encryption,
        proposal,
        request,
        &Owner {
            user_id,
            authorization_version,
        },
        &original,
    )? != proof
    {
        return Err(InferenceError::Forbidden);
    }
    if approved {
        sqlx::query(
            "UPDATE public.service_action_authorizations SET status='invalidated',encrypted_arguments=NULL,
                    notification_due_at=NULL,finished_at=clock_timestamp(),wake_due_at=clock_timestamp()
             WHERE id=$1",
        )
        .bind(request)
        .execute(&mut **db)
        .await
        .map_err(storage)?;
        super::notifications::changed(db).await.map_err(storage)?;
        return Ok(Some(HumanDecision::Approved));
    }
    Ok(Some(HumanDecision::Denied))
}
