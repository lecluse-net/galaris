use super::{
    ApprovalOutcome, DirectoryApprovalProposal, DirectoryReceipt, Encryption, InferenceError, Tx,
    Uuid, fingerprint_bytes, storage,
};

#[derive(Clone, Copy)]
pub(crate) enum HumanDecision {
    Approved,
    Completed,
    CompletedMissing,
    Denied,
}

impl HumanDecision {
    fn status(self) -> &'static str {
        match self {
            Self::Approved => "approved",
            Self::Completed | Self::CompletedMissing => "completed",
            Self::Denied => "denied",
        }
    }
}

/// Verify the historical row against the originating sealed invocation. A
/// completed read also requires the same authenticated receipt in Services.
pub(crate) async fn matches_human_history(
    db: &mut Tx<'_>,
    encryption: &Encryption,
    proposal: &DirectoryApprovalProposal,
    request: Uuid,
    decision: HumanDecision,
    completed_content: Option<&str>,
) -> Result<bool, InferenceError> {
    let identity = proposal.identity(encryption)?;
    let arguments_fingerprint = fingerprint_bytes(encryption, &identity.arguments);
    let row: Option<(String, Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT r.configuration_fingerprint, r.encrypted_arguments, r.encrypted_receipt
         FROM public.service_action_authorizations r
         JOIN public.agents a ON a.id=r.agent_id AND a.user_id=r.approver_user_id
            AND a.authorization_version=r.policy_version AND a.deleted_at IS NULL
         JOIN public.users u ON u.id=r.approver_user_id AND u.is_active
         WHERE r.id=$1 AND r.operation_key=$2 AND r.agent_id=$3 AND r.context_key=$4 AND r.fingerprint=$5
           AND r.service_id=$6 AND r.connection_id=$7 AND r.status=$8
           AND r.source='mcp' AND r.runtime='internal' AND r.capability_kind='tool' AND r.capability_name=$9
           AND r.runtime_grant_id IS NULL AND r.runtime_grant_ref IS NULL AND r.runtime_permission_id IS NULL
           AND NOT r.dispatch_expected AND r.decision_source='human' AND r.decided_at IS NOT NULL
           AND (r.mode='ask' OR (r.policy_source='connection'
                AND ((r.mode='enabled' AND r.status IN ('approved','completed'))
                     OR (r.mode='disabled' AND r.status='denied'))))
           AND (r.claimed_at IS NOT NULL)=(r.status='completed')
           AND (r.finished_at IS NOT NULL)=(r.status IN ('completed','denied'))",
    )
    .bind(request)
    .bind(&identity.operation_key)
    .bind(proposal.agent_id)
    .bind(identity.context_key)
    .bind(&arguments_fingerprint)
    .bind(proposal.scope.service_id)
    .bind(proposal.scope.connection_id)
    .bind(decision.status())
    .bind(proposal.read().name())
    .fetch_optional(&mut **db)
    .await
    .map_err(storage)?;
    let Some((configuration, arguments, receipt)) = row else {
        return Ok(false);
    };
    match (
        decision,
        completed_content,
        arguments.as_deref(),
        receipt.as_deref(),
    ) {
        (HumanDecision::Approved, None, Some(sealed), None) => Ok(super::open_arguments(encryption, proposal, request, sealed)
            .is_ok_and(|(value, _)| value == identity.arguments)),
        (HumanDecision::Denied, None, None, None) => Ok(true),
        (
            HumanDecision::Completed | HumanDecision::CompletedMissing,
            expected,
            None,
            Some(sealed),
        ) => {
            let Ok(raw) = encryption.decrypt(sealed) else {
                return Ok(false);
            };
            let Ok(receipt) = serde_json::from_str::<DirectoryReceipt>(&raw) else {
                return Ok(false);
            };
            if !receipt.matches(
                request,
                proposal.operation_id,
                &identity.operation_key,
                &arguments_fingerprint,
                &configuration,
            ) {
                return Ok(false);
            }
            Ok(
                match (decision, expected, receipt.outcome(proposal.read())) {
                    (
                        HumanDecision::Completed,
                        Some(expected),
                        Ok(ApprovalOutcome::Completed(page)),
                    ) => page == expected,
                    (
                        HumanDecision::CompletedMissing,
                        None,
                        Ok(ApprovalOutcome::CompletedMissing),
                    ) => true,
                    _ => false,
                },
            )
        }
        _ => Ok(false),
    }
}
