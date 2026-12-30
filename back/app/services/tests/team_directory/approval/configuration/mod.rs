use super::super::{
    ApprovalProof, DeepContext, DirectoryApprovalInput, DirectoryApprovalProposal, Owner,
    PolicyMode, PolicySource, Snapshot,
};
use super::*;
use crate::core::params::crypto::Encryption;
use uuid::Uuid;

#[test]
fn managed_approvals_bind_extra_configuration_without_relaxing_scope() {
    let agent = || AgentService {
        label: "Synthetic".into(),
        can_disable: true,
        connection_schema: json!({"params":{
            "label":{"type":"string"},
            (MANAGEMENT):{"type":"string","description":"services.connectionParamDescriptions.peerCommunication"}
        }}),
        protocols: json!({"calendar":{"settings":{"label":"Synthetic"}}}),
    };
    let approved = project(agent(), vec![("label".into(), "example".into())], "agent").unwrap();
    assert_eq!(approved.tool["calendar"]["settings"]["label"], "Synthetic");
    assert_eq!(approved.params["label"], "example");
    assert!(
        project(
            agent(),
            vec![(MANAGEMENT.into(), "invalid".into())],
            "agent"
        )
        .is_err()
    );
}

#[test]
fn team_directory_authorizations_match_the_python_canonical_fingerprints() {
    let encryption = Encryption::from_master_key(
        Some("synthetic shared approval master key for fixtures"),
        false,
    )
    .unwrap();
    let proposal = DirectoryApprovalProposal {
        agent_id: 7,
        operation_id: Uuid::from_u128(4),
        context: DeepContext {
            session_id: Uuid::from_u128(1),
            submission_id: Uuid::from_u128(2),
            room_id: Uuid::from_u128(3),
            requester_user_id: 27,
        }
        .into(),
        scope: PolicyScope {
            service_id: 18,
            connection_id: 19,
        },
        arguments: DirectoryApprovalInput::List(
            serde_json::from_value(json!({"search":"Équipe"})).unwrap(),
        ),
    };
    let members = DirectoryApprovalProposal {
        arguments: DirectoryApprovalInput::Members(
            serde_json::from_value(json!({"team_id":41, "search":"Équipe"})).unwrap(),
        ),
        ..proposal.clone()
    };
    for (proposal, expected_arguments, expected_fingerprints) in [
        (
            proposal,
            r#"{"limit":50,"offset":0,"search":"Équipe"}"#,
            [
                "a7adf9e8835d2a3ab9f5eb03ff0adcd61d87288479f3ab04fc2ded238b0d7f76",
                "fa6792d440619ae5b48544f7d0c90e0dcfc7bc166533890e7da44b12573fbef5",
                "0bdf229ce958ba97b4a6f37cf15121a8490347c83d88eecc19bc4aad43d5476a",
                "d587a50823d209d8796fae9dd1b6572d2f739e852d8f4df4973b2e9f1dcefbb4",
                "aee6d089a637030b0b0819db4bfe1d4819889a1c4d9aea4dbfd6b7755455d58f",
            ],
        ),
        (
            members,
            r#"{"kind":null,"limit":50,"offset":0,"search":"Équipe","team_id":41}"#,
            [
                "f25e45344c064fed5a11c899c43908851cc23285427be43e0f51206103df7575",
                "91110ee716337013393d15c643dadb4d5d93741e9126686c6523ee26b3035f85",
                "a21c7af56be1ca27335283545c3b3732b8d483ea53d8e77a6dc2948928700d4d",
                "37eb9e2fb41e209191cee1c88b32115292f2d9e3533a7fdbe50403cc7dd0bac4",
                "ce3a3b1e7f30f8a80efcca805dffdb0399d2cc521b9b150ba80ffd293681cc91",
            ],
        ),
    ] {
        let configuration = project(
            AgentService {
                label: "Synthetic Agent".into(),
                can_disable: true,
                connection_schema: json!({}),
                protocols: json!({}),
            },
            Vec::new(),
            "agent",
        )
        .unwrap();
        let snapshot = Snapshot::new(
            &encryption,
            &proposal,
            proposal.identity(&encryption).unwrap(),
            Owner {
                user_id: 20,
                authorization_version: 0,
            },
            PolicyMode::Ask,
            PolicySource::Connection,
            configuration,
        )
        .unwrap();
        let proof = ApprovalProof::new(
            &encryption,
            &proposal,
            Uuid::from_u128(5),
            &snapshot.owner,
            &snapshot.configuration_fingerprint,
        )
        .unwrap();
        assert_eq!(snapshot.arguments, expected_arguments);
        assert_eq!(
            [
                snapshot.operation_key,
                snapshot.fingerprint,
                snapshot.configuration_fingerprint,
                snapshot.remember_fingerprint,
                hex::encode(proof.0),
            ],
            expected_fingerprints
        );
    }
}
