use crate::core::user::Actor;

use super::{
    ApprovalProof, ApprovalStatus, DirectoryApprovalProposal, Encryption, InferenceError, Tx,
    authorize, lock_owner, lock_remember_service, locked_row, snapshot, storage,
};
use uuid::Uuid;

/// Commit a human's first valid decision for the proposal verified by the Deep
/// owner. The route holds that room and parked submission in this transaction.
#[cfg(test)]
pub(super) async fn answer_once(
    db: &mut Tx<'_>,
    encryption: &Encryption,
    proposal: &DirectoryApprovalProposal,
    request_id: Uuid,
    actor: &Actor,
    approved: bool,
) -> Result<bool, InferenceError> {
    answer(db, encryption, proposal, request_id, actor, approved, None).await
}

pub(crate) async fn answer(
    db: &mut Tx<'_>,
    encryption: &Encryption,
    proposal: &DirectoryApprovalProposal,
    request_id: Uuid,
    actor: &Actor,
    approved: bool,
    remember: Option<ApprovalProof>,
) -> Result<bool, InferenceError> {
    let role = actor
        .role_id
        .filter(|role| *role > 0)
        .ok_or(InferenceError::Forbidden)?;
    if !actor.web_session {
        return Err(InferenceError::Forbidden);
    }
    if remember.is_some() {
        if !matches!(proposal.context, super::ApprovalContext::Deep(_)) {
            return Err(InferenceError::Forbidden);
        }
        // Same order as parking and consumption. Take the Service writer lock
        // before reading the effective policy or the absent override row.
        lock_owner(db, proposal.agent_id).await?;
        lock_remember_service(db, proposal.scope.service_id).await?;
    }
    let current = snapshot(db, encryption, proposal).await?;
    if current.owner.user_id != actor.user.id
        || !lock_human_privilege(db, actor, role, "PERMISSION_DECIDE").await?
    {
        return Err(InferenceError::Forbidden);
    }
    let row = locked_row(db, proposal, &current, Some(request_id))
        .await?
        .ok_or(InferenceError::Forbidden)?;
    let request = row.request(encryption, proposal, &current)?;
    if request.status != ApprovalStatus::Pending {
        return Ok(false);
    }
    if let Some(proof) = remember
        && (request.proof != Some(proof)
            || row.remember_configuration_fingerprint.as_deref()
                != Some(current.remember_fingerprint.as_str()))
    {
        return Err(InferenceError::Forbidden);
    }
    let mode = remember.map(|_| if approved { "enabled" } else { "disabled" });
    // Recheck expiration at the write boundary after acquiring the row lock.
    // The wake outbox belongs to resolution, which may run in a later worker.
    let updated = sqlx::query_scalar::<_, Uuid>(
        "UPDATE public.service_action_authorizations
         SET status = CASE WHEN $2 THEN 'approved' ELSE 'denied' END,
             decision_source = 'human', decided_at = clock_timestamp(),
             encrypted_arguments = CASE WHEN $2 THEN encrypted_arguments ELSE NULL END,
             finished_at = CASE WHEN $2 THEN NULL ELSE clock_timestamp() END,
             notification_due_at = NULL, wake_due_at = clock_timestamp(),
             mode = coalesce($3, mode), policy_source = CASE WHEN $3 IS NULL THEN policy_source ELSE 'connection' END
         WHERE id = $1 AND status = 'pending' AND mode = 'ask'
           AND decision_source IS NULL AND decided_at IS NULL
           AND claimed_at IS NULL AND finished_at IS NULL AND encrypted_receipt IS NULL
           AND (expires_at IS NULL OR expires_at > clock_timestamp())
         RETURNING id",
    )
    .bind(request_id)
    .bind(approved)
    .bind(mode)
    .fetch_optional(&mut **db)
    .await
    .map_err(storage)?;
    if updated != Some(request_id) {
        return Ok(false);
    }
    if !approved && let super::DirectoryApprovalInput::Mail(mail)=&proposal.arguments && mail.receipt.is_some(){
        mail.apply(db,Some(request_id),false).await?;
    }
    if !approved && let super::DirectoryApprovalInput::Mail(mail)=&proposal.arguments && let Some(delivery)=mail.delivery{
        sqlx::query("UPDATE public.mail_outbound_deliveries SET status='rejected',reviewed_at=now(),updated_at=now(),reviewed_by_user_id=approver_user_id WHERE id=$1 AND authorization_id=$2 AND status='claimed'")
        .bind(delivery).bind(request_id).execute(&mut **db).await.map_err(storage)?;
    }
    if let Some(mode) = mode {
        sqlx::query(
            "INSERT INTO public.connection_function_state (connection_id, capability_kind, function_name, enabled, state)
             VALUES ($1,'tool',$2,$3,$4)
             ON CONFLICT ON CONSTRAINT uq_connection_function DO UPDATE SET enabled=EXCLUDED.enabled,state=EXCLUDED.state",
        )
        .bind(proposal.scope.connection_id)
        .bind(proposal.read().name())
        .bind(approved)
        .bind(mode)
        .execute(&mut **db)
        .await
        .map_err(storage)?;
    }
    Ok(true)
}

pub(crate) async fn lock_human_privilege(
    db: &mut Tx<'_>,
    actor: &Actor,
    role: i32,
    permission: &str,
) -> Result<bool, InferenceError> {
    // Recheck the identity and authentication version before taking the grant
    // or refresh-session lock. A global manager need not own this Agent.
    let version = sqlx::query_scalar::<_, i32>(
        "SELECT auth_version FROM public.users WHERE id = $1 AND is_active FOR SHARE",
    )
    .bind(actor.user.id)
    .fetch_optional(&mut **db)
    .await
    .map_err(storage)?;
    if version != Some(actor.auth_version)
        || !authorize::lock_any(db, actor.user.id, Some(role), &[permission])
            .await
            .map_err(storage)?
    {
        return Ok(false);
    }
    if let Some(family) = &actor.session_family {
        let current = sqlx::query_scalar::<_, bool>(
            "SELECT true FROM public.user_refresh_sessions
             WHERE user_id = $1 AND family_id = $2 AND revoked_at IS NULL
               AND expires_at > clock_timestamp() LIMIT 1 FOR SHARE",
        )
        .bind(actor.user.id)
        .bind(family)
        .fetch_optional(&mut **db)
        .await
        .map_err(storage)?;
        return Ok(current.is_some());
    }
    Ok(true)
}
