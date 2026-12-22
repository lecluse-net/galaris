//! A generation uses the same approval as the detached multimedia worker.
//! Reserving work and binding the permit are a single local transaction.
//! Provider dispatch and the final receipt remain owned by multimedia.
use sqlx::Acquire;

use super::*;
use crate::app::{
    multimedia::{self, RunError},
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
mod tests {
    use super::*;

    #[test]
    fn generation_replay_rechecks_delegation_after_binding_the_permit() {
        let key =
            Encryption::from_master_key(Some("synthetic multimedia ledger fixture key"), false)
                .unwrap();
        let operation_id = Uuid::new_v4();
        let change = crate::app::services::service_change::Request::new(
            ServiceChange::Generation(multimedia::contracts::Operation::SoundGenerate),
            json!({"prompt":"Distant thunder","destination":"file://","duration":5}),
            [1; 32],
            operation_id,
        )
        .unwrap();
        let proposal = DirectoryApprovalProposal {
            agent_id: 3,
            operation_id,
            context: ApprovalContext::Principal {
                token_id: 7,
                token_hash: [12; 32],
            },
            scope: PolicyScope {
                service_id: 11,
                connection_id: 12,
            },
            arguments: DirectoryApprovalInput::Service(change),
        };
        let live = |account: i32| {
            let mut tool = multimedia::principal_configuration(true)["tool"].clone();
            tool["delegation"] = json!({"authority":account,"reference_before":{"eligible":true}});
            Snapshot::new(
                &key,
                &proposal,
                proposal.identity(&key).unwrap(),
                Owner {
                    user_id: 23,
                    authorization_version: 1,
                },
                PolicyMode::Ask,
                PolicySource::Software,
                super::super::configuration::AgentConfiguration {
                    label: "Multimedia".into(),
                    tool,
                    params: Default::default(),
                },
            )
            .unwrap()
        };
        let initial = live(1);
        let changed = live(2);
        let mut row = ActionRow {
            id: Uuid::new_v4(),
            mode: "ask".into(),
            policy_source: "software".into(),
            status: "executing".into(),
            decision_source: Some("human".into()),
            human_decided: true,
            unexpired: true,
            fingerprint: initial.fingerprint.clone(),
            configuration_fingerprint: initial.configuration_fingerprint.clone(),
            remember_configuration_fingerprint: Some(initial.remember_fingerprint.clone()),
            encrypted_arguments: None,
            encrypted_receipt: None,
        };
        for status in ["executing", "completed"] {
            row.status = status.into();
            if status == "completed" {
                row.encrypted_receipt = Some(key.encrypt("{}"));
            }
            assert_eq!(
                row.request(&key, &proposal, &initial).unwrap().status,
                ApprovalStatus::Completed
            );
            assert!(row.request(&key, &proposal, &changed).is_err());
        }
    }

    #[test]
    fn generation_consent_binds_the_visible_principal_and_only_the_managed_account() {
        let context = ApprovalContext::Principal {
            token_id: 7,
            token_hash: [12; 32],
        };
        let mut snapshot = multimedia::principal_configuration(true);
        snapshot["tool"]["delegation"] = json!({"authority":"synthetic"});
        let current =
            configuration(context, PolicyMode::Ask, PolicySource::Software, &snapshot).unwrap();
        assert_eq!(
            current["context_snapshot"],
            json!({"token_id":7,"token_hash":"0c".repeat(32)})
        );
        assert_eq!(current["classification"], "ask");
        assert!(current["tool"].get("delegation").is_none());
        assert!(
            configuration(
                context,
                PolicyMode::Enabled,
                PolicySource::Software,
                &snapshot
            )
            .is_err()
        );
        assert_eq!(
            configuration(
                context,
                PolicyMode::Enabled,
                PolicySource::Connection,
                &snapshot
            )
            .unwrap(),
            current
        );
        let other = ApprovalContext::Principal {
            token_id: 7,
            token_hash: [13; 32],
        };
        assert_ne!(
            configuration(other, PolicyMode::Ask, PolicySource::Software, &snapshot).unwrap(),
            current
        );
        snapshot["params"] = json!({"account_email":"synthetic@example.invalid"});
        assert!(
            configuration(context, PolicyMode::Ask, PolicySource::Software, &snapshot).is_err()
        );
    }
}
