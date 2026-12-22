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
        if !super::remember::supports_remember(db, proposal).await? {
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
    if !approved && let super::DirectoryApprovalInput::Mail(mail) = &proposal.arguments {
        mail.reject(db, request_id).await?;
    }
    if let Some(mode) = mode {
        sqlx::query(
            "INSERT INTO public.connection_function_state (connection_id, capability_kind, function_name, enabled, state)
             VALUES ($1,'tool',$2,$3,$4)
             ON CONFLICT ON CONSTRAINT uq_connection_function DO UPDATE SET enabled=EXCLUDED.enabled,state=EXCLUDED.state
             WHERE (connection_function_state.enabled,connection_function_state.state)
                IS DISTINCT FROM (EXCLUDED.enabled,EXCLUDED.state)",
        )
        .bind(proposal.scope.connection_id)
        .bind(proposal.read().name())
        .bind(approved)
        .bind(mode)
        .execute(&mut **db)
        .await
        .map_err(storage)?;
    }
    super::notifications::changed(db).await.map_err(storage)?;
    Ok(true)
}

pub(crate) async fn lock_human_privilege(
    db: &mut Tx<'_>,
    actor: &Actor,
    role: i32,
    permission: &str,
) -> Result<bool, InferenceError> {
    // The core check binds the selected role and current authentication
    // version, then rechecks the browser session after any account-lock wait.
    if !actor.web_session || actor.role_id != Some(role) {
        return Ok(false);
    }
    Ok(authorize::lock_grant_language(db, actor, &[permission])
        .await
        .map_err(storage)?
        .is_some())
}
