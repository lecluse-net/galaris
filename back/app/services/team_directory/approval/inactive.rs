use super::{
    ApprovalProof, DirectoryApprovalProposal, Encryption, FromRow, InferenceError, Owner, Tx, Uuid,
    answer::lock_human_privilege, authorize, fingerprint_bytes, lock_owner, storage,
};
use crate::core::user::Actor;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InactiveStatus {
    Expired,
    Invalidated,
}

#[derive(FromRow)]
struct ArchivedAction {
    approver_user_id: i32,
    policy_version: i32,
    configuration_fingerprint: String,
    status: String,
    decision_source: Option<String>,
    expired: bool,
    before_dispatch: bool,
    cancelled: bool,
}

impl ArchivedAction {
    fn unconsumed(&self) -> bool {
        self.before_dispatch && matches!(self.status.as_str(), "pending" | "approved")
    }
}

/// Verify an inactive approval using the original sealed identity. This does
/// not inspect live permission settings or return any authority to dispatch.
pub(crate) async fn inactive_status(
    db: &mut Tx<'_>,
    encryption: &Encryption,
    proposal: &DirectoryApprovalProposal,
    request_id: Uuid,
    proof: ApprovalProof,
) -> Result<Option<InactiveStatus>, InferenceError> {
    let row = verify_action(
        db,
        encryption,
        proposal,
        request_id,
        proof,
        LockAction::Shared,
    )
    .await?;
    let status = match row.status.as_str() {
        "expired" => InactiveStatus::Expired,
        "invalidated" => InactiveStatus::Invalidated,
        "denied" if row.decision_source.as_deref() == Some("connection_off") => InactiveStatus::Invalidated,
        "pending" | "approved" if row.expired => InactiveStatus::Expired,
        _ => return Ok(None),
    };
    if !row.before_dispatch {
        return Err(InferenceError::Forbidden);
    }
    Ok(Some(status))
}

pub(crate) async fn cancel_unconsumed(
    db: &mut Tx<'_>,
    encryption: &Encryption,
    proposal: &DirectoryApprovalProposal,
    request_id: Uuid,
    proof: ApprovalProof,
    actor: &Actor,
) -> Result<bool, InferenceError> {
    let role = actor
        .role_id
        .filter(|role| *role > 0)
        .ok_or(InferenceError::Forbidden)?;
    if !actor.web_session {
        return Err(InferenceError::Forbidden);
    }
    let owner = lock_owner(db, proposal.agent_id).await?;
    if !lock_human_privilege(db, actor, role, "PERMISSION_REVOKE").await?
        || (owner.user_id != actor.user.id
            && !authorize::lock_any(db, actor.user.id, Some(role), &["AGENT_MANAGE_ALL"])
                .await
                .map_err(storage)?)
    {
        return Err(InferenceError::Forbidden);
    }
    let row = verify_action(
        db,
        encryption,
        proposal,
        request_id,
        proof,
        LockAction::Exclusive,
    )
    .await?;
    if !row.unconsumed() {
        return Ok(false);
    }
    let changed = sqlx::query(
        "WITH decision AS (SELECT clock_timestamp() AS cancellation_time)
         UPDATE public.service_action_authorizations SET status='invalidated',
           cancelled_by_user_id=$2,cancelled_at=decision.cancellation_time,
           finished_at=decision.cancellation_time,wake_due_at=decision.cancellation_time,
           encrypted_arguments=NULL,notification_due_at=NULL
         FROM decision WHERE id=$1",
    )
    .bind(request_id)
    .bind(actor.user.id)
    .execute(&mut **db)
    .await
    .map_err(storage)?;
    if changed.rows_affected() != 1 {
        return Ok(false);
    }
    super::notifications::changed(db).await.map_err(storage)?;
    Ok(true)
}

pub(crate) async fn can_cancel(
    db: &mut Tx<'_>,
    encryption: &Encryption,
    proposal: &DirectoryApprovalProposal,
    request_id: Uuid,
    proof: ApprovalProof,
) -> Result<bool, InferenceError> {
    match verify_action(
        db,
        encryption,
        proposal,
        request_id,
        proof,
        LockAction::None,
    )
    .await
    {
        Ok(row) => Ok(row.unconsumed()),
        Err(InferenceError::Forbidden) => Ok(false),
        Err(error) => Err(error),
    }
}

pub(crate) async fn cancelled_history(
    db: &mut Tx<'_>,
    encryption: &Encryption,
    proposal: &DirectoryApprovalProposal,
    request_id: Uuid,
    proof: ApprovalProof,
) -> Result<bool, InferenceError> {
    match verify_action(
        db,
        encryption,
        proposal,
        request_id,
        proof,
        LockAction::None,
    )
    .await
    {
        Ok(row) => Ok(row.status == "invalidated" && row.before_dispatch && row.cancelled),
        Err(InferenceError::Forbidden) => Ok(false),
        Err(error) => Err(error),
    }
}

enum LockAction {
    None,
    Shared,
    Exclusive,
}

async fn verify_action(
    db: &mut Tx<'_>,
    encryption: &Encryption,
    proposal: &DirectoryApprovalProposal,
    request_id: Uuid,
    proof: ApprovalProof,
    lock: LockAction,
) -> Result<ArchivedAction, InferenceError> {
    let identity = proposal.identity(encryption)?;
    let lock = match lock {
        LockAction::None => "",
        LockAction::Shared => "FOR SHARE",
        LockAction::Exclusive => "FOR UPDATE",
    };
    let row = sqlx::query_as::<_, ArchivedAction>(sqlx::AssertSqlSafe(format!(
        "SELECT approver_user_id, policy_version, configuration_fingerprint, status, decision_source,
                COALESCE(expires_at <= clock_timestamp(),false) AS expired,
                (claimed_at IS NULL AND dispatch_claimed_at IS NULL AND encrypted_receipt IS NULL) AS before_dispatch,
                (cancelled_at IS NOT NULL AND finished_at IS NOT DISTINCT FROM cancelled_at AND encrypted_arguments IS NULL
                 AND notification_due_at IS NULL) AS cancelled
         FROM public.service_action_authorizations
         WHERE id = $1 AND operation_key = $2 AND agent_id = $3 AND context_key = $4 AND fingerprint = $5
           AND (service_id = $6 OR service_id IS NULL) AND (connection_id = $7 OR connection_id IS NULL)
           AND source = 'mcp' AND runtime = 'internal' AND capability_kind = 'tool' AND capability_name = $8
           AND runtime_grant_id IS NULL AND runtime_grant_ref IS NULL AND runtime_permission_id IS NULL
           AND NOT dispatch_expected
         {lock}",
    ))).bind(request_id).bind(identity.operation_key).bind(proposal.agent_id).bind(identity.context_key)
     .bind(fingerprint_bytes(encryption, &identity.arguments))
     .bind(proposal.scope.service_id).bind(proposal.scope.connection_id)
     .bind(proposal.read().name())
     .fetch_optional(&mut **db).await.map_err(storage)?.ok_or(InferenceError::Forbidden)?;
    let owner = Owner {
        user_id: row.approver_user_id,
        authorization_version: row.policy_version,
    };
    if ApprovalProof::new(
        encryption,
        proposal,
        request_id,
        &owner,
        &row.configuration_fingerprint,
    )? != proof
    {
        return Err(InferenceError::Forbidden);
    }
    Ok(row)
}
