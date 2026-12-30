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
