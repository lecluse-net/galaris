//! A generation uses the same approval as the detached multimedia worker.
//! Reserving work and binding the permit are a single local transaction.
//! Provider dispatch and the final receipt remain owned by multimedia.
use sqlx::Acquire;

use super::*;
use crate::app::{
    services::providers::multimedia::{self, RunError},
    services::native_capabilities::ServiceChange,
};

pub(super) fn applies(proposal: &DirectoryApprovalProposal) -> bool {
    matches!(
        proposal.read(),
        Action::Service(ServiceChange::Generation(_))
    )
}

pub(super) fn configuration(
    context: ApprovalContext,
    mode: PolicyMode,
    source: PolicySource,
    snapshot: &Value,
) -> Result<Value, InferenceError> {
    // The configuration fingerprint is independent of the reviewed mode.
    // The ledger and detached worker both check the live mode and source.
    if !matches!(context, ApprovalContext::Principal { .. })
        || !(mode == PolicyMode::Ask
            || (mode == PolicyMode::Enabled && source == PolicySource::Connection))
    {
        return Err(InferenceError::Forbidden);
    }
    let mut tool = snapshot["tool"].clone();
    tool.as_object_mut()
        .and_then(|o| o.remove("delegation"))
        .ok_or(InferenceError::Forbidden)?;
    let can_disable = tool["can_disable"]
        .as_bool()
        .ok_or(InferenceError::Forbidden)?;
    let mut current = multimedia::principal_configuration(can_disable);
    if tool != current["tool"] || snapshot["params"] != current["params"] {
        return Err(InferenceError::Forbidden);
    }
    current["context_snapshot"] = context.snapshot();
    Ok(current)
}

fn error(e: RunError) -> InferenceError {
    match e {
        RunError::Database(_) | RunError::StorageUnavailable => InferenceError::Storage,
        RunError::IdempotencyConflict => {
            InferenceError::InvalidRequest("This media invocation key is already in use.")
        }
        RunError::InvalidCheckpoint => {
            InferenceError::InvalidRequest("Invalid media generation request.")
        }
        _ => InferenceError::Forbidden,
    }
}

pub(crate) async fn generation(
    db: &mut Tx<'_>,
    encryption: &Encryption,
    proposal: &DirectoryApprovalProposal,
    id: Uuid,
) -> Result<Value, InferenceError> {
    let ApprovalContext::Principal { token_id, .. } = proposal.context else {
        return Err(InferenceError::Forbidden);
    };
    let DirectoryApprovalInput::Service(change) = &proposal.arguments else {
        return Err(InferenceError::Forbidden);
    };
    if !applies(proposal) {
        return Err(InferenceError::Forbidden);
    }
    let (request, invocation_key) = change.generation()?;
    let snapshot = super::snapshot(db, encryption, proposal).await?;
    let row = locked_row(db, proposal, &snapshot, Some(id))
        .await?
        .ok_or(InferenceError::Forbidden)?;
    let decision = row.request(encryption, proposal, &snapshot)?;
    if !authorize::lock_any(db, snapshot.owner.user_id, None, &["PERMISSION_DECIDE"])
        .await
        .map_err(storage)?
    {
        return Err(InferenceError::Forbidden);
    }
    match decision.status {
        ApprovalStatus::Completed => {
            let view =
                multimedia::replay_managed_in(db, encryption, proposal.agent_id, token_id, id)
                    .await
                    .map_err(error)?;
            serde_json::to_value(view).map_err(|_| InferenceError::Storage)
        }
        ApprovalStatus::Approved => {
            // A caller can turn a tool error into a successful RPC reply. Roll
            // back the claim even when it commits that outer transaction.
            let mut effect = db.begin().await.map_err(storage)?;
            let changed = sqlx::query(
                "UPDATE public.service_action_authorizations
                SET status='executing',claimed_at=clock_timestamp(),notification_due_at=NULL
                WHERE id=$1 AND status='approved'
                  AND ((mode='ask' AND decision_source='human') OR
                      (mode='enabled' AND policy_source='connection' AND decision_source IN ('human','policy')))
                  AND claimed_at IS NULL AND finished_at IS NULL AND NOT dispatch_expected
                  AND dispatch_claimed_at IS NULL AND deferred_payload_fingerprint IS NULL
                  AND (expires_at IS NULL OR expires_at>clock_timestamp())",
            )
            .bind(id)
            .execute(&mut *effect)
            .await
            .map_err(storage)?
            .rows_affected();
            if changed != 1 {
                effect.rollback().await.map_err(storage)?;
                return Err(InferenceError::Forbidden);
            }
            let result = Box::pin(multimedia::admit_managed_in(
                &mut effect,
                encryption,
                proposal.agent_id,
                token_id,
                id,
                request,
                invocation_key,
            ))
            .await
            .map_err(error)
            .and_then(|view| serde_json::to_value(view).map_err(|_| InferenceError::Storage));
            if result.is_ok() {
                effect.commit().await.map_err(storage)?;
            } else {
                effect.rollback().await.map_err(storage)?;
            }
            result
        }
        _ => Err(InferenceError::Forbidden),
    }
}

#[cfg(test)]
#[path = "../../tests/team_directory/approval/generation/mod.rs"]
mod tests;
