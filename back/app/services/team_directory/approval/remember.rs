use super::{
    ApprovalProof, DirectoryApprovalProposal, Encryption, HumanDecision, InferenceError, Owner,
    PolicyMode, Snapshot, Tx, Uuid, configuration, fingerprint_bytes, lock_internal_execute,
    lock_policy_for, storage,
};

/// Serialize with Services administration, including insertion of a new local rule.
pub(crate) async fn lock_remember_service(
    db: &mut Tx<'_>,
    service_id: i32,
) -> Result<(), InferenceError> {
    lock_internal_execute(db).await?;
    sqlx::query_scalar::<_, bool>(
        "SELECT true FROM public.services WHERE id=$1 AND code='agent' FOR UPDATE",
    )
    .bind(service_id)
    .fetch_optional(&mut **db)
    .await
    .map_err(storage)?
    .map(|_| ())
    .ok_or(InferenceError::Forbidden)
}

pub(super) fn supports_remember(proposal: &DirectoryApprovalProposal) -> bool {
    matches!(proposal.context, super::ApprovalContext::Deep(_) | super::ApprovalContext::Work { .. })
        && proposal.read().directory().is_ok()
}

/// The review projection checks the live policy without taking decision locks.
pub(crate) async fn can_remember(
    db: &mut Tx<'_>,
    encryption: &Encryption,
    proposal: &DirectoryApprovalProposal,
    request: Uuid,
    proof: ApprovalProof,
) -> Result<bool, InferenceError> {
    if !supports_remember(proposal) {
        return Ok(false);
    }
    let identity = proposal.identity(encryption)?;
    let (scope, mode, source) = lock_policy_for(db, proposal.agent_id, proposal.read()).await?;
    if scope != proposal.scope || mode != PolicyMode::Ask {
        return Ok(false);
    }
    let row: Option<(i32, i32, String, String, Option<String>)> = sqlx::query_as(
        "SELECT r.approver_user_id,r.policy_version,r.policy_source,r.configuration_fingerprint,
                r.remember_configuration_fingerprint
         FROM public.service_action_authorizations r
         JOIN public.agents a ON a.id=r.agent_id AND a.user_id=r.approver_user_id
              AND a.authorization_version=r.policy_version AND a.deleted_at IS NULL
         JOIN public.users u ON u.id=r.approver_user_id AND u.is_active
         WHERE r.id=$1 AND r.operation_key=$2 AND r.agent_id=$3 AND r.context_key=$4 AND r.fingerprint=$5
           AND r.service_id=$6 AND r.connection_id=$7 AND r.capability_name=$8
           AND r.source='mcp' AND r.runtime='internal' AND r.capability_kind='tool'
           AND r.mode='ask' AND r.status='pending' AND (r.expires_at IS NULL OR r.expires_at>clock_timestamp())
           AND r.runtime_grant_id IS NULL AND r.runtime_grant_ref IS NULL AND r.runtime_permission_id IS NULL
           AND NOT r.dispatch_expected",
    )
    .bind(request)
    .bind(&identity.operation_key)
    .bind(proposal.agent_id)
    .bind(&identity.context_key)
    .bind(fingerprint_bytes(encryption, &identity.arguments))
    .bind(scope.service_id)
    .bind(scope.connection_id)
    .bind(proposal.read().name())
    .fetch_optional(&mut **db)
    .await
    .map_err(storage)?;
    let Some((user_id, authorization_version, policy_source, original, Some(remember))) = row
    else {
        return Ok(false);
    };
    let owner = Owner {
        user_id,
        authorization_version,
    };
    let configuration = match configuration::load(db, scope).await {
        Ok(configuration) => configuration,
        Err(InferenceError::Forbidden) => return Ok(false),
        Err(error) => return Err(error),
    };
    let current = Snapshot::new(
        encryption,
        proposal,
        identity,
        owner,
        mode,
        source,
        configuration,
    )?;
    Ok(current.policy_source == policy_source
        && current.configuration_fingerprint == original
        && current.remember_fingerprint == remember
        && ApprovalProof::new(encryption, proposal, request, &current.owner, &original)? == proof)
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
    let identity = proposal.identity(encryption)?;
    let row: Option<(i32, i32, String, bool)> = sqlx::query_as(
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
    .map_err(storage)?;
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
