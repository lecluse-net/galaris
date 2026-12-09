use super::*;

#[test]
fn parked_directory_checkpoint_preserves_legacy_list_and_binds_members_errors() {
    let encryption =
        Encryption::from_master_key(Some("synthetic directory checkpoint key"), false).unwrap();
    let mut pending = Pending {
        claim: DeepClaim {
            session_id: Uuid::new_v4(),
            submission_id: Uuid::new_v4(),
            lease_token: Uuid::new_v4(),
            agent_id: 1,
            model_id: 2,
            model_code: "synthetic-claude".into(),
            reasoning_effort: None,
            request_limit: Some(3),
            driver: DeepDriver::ClaudeEmbedded,
        },
        room_id: Uuid::new_v4(),
        requester_user_id: 3,
        service_id: 4,
        connection_id: 5,
        operation_id: Uuid::new_v4(),
        request_id: Uuid::new_v4(),
        approval_proof: None,
        tool_calls_used: 1,
        read: DirectoryRead::List,
        call: TeamListCall {
            provider_id: "toolu_synthetic".into(),
            arguments: json!({"limit":1}).as_object().unwrap().clone(),
        },
        list_prefix: None,
        tape: None,
        resolution: None,
    };
    let session = pending.claim.session_id;
    let submission = pending.claim.submission_id;
    let legacy = pending.seal(&encryption).unwrap();
    let legacy_json: Value = serde_json::from_str(&encryption.decrypt(&legacy).unwrap()).unwrap();
    assert!(
        legacy_json["data"]["rust_pending_team_list"]
            .get("read")
            .is_none()
    );
    let list = Pending::read(&encryption, &legacy, session, submission).unwrap();
    assert_eq!(list.read, DirectoryRead::List);
    assert!(list.call.input(DirectoryRead::Members).is_err());

    pending.read = DirectoryRead::Members;
    pending.call.arguments = json!({"team_id":9}).as_object().unwrap().clone();
    pending.resolution = Some(Resolution::ApprovedMissing);
    let members = pending.seal(&encryption).unwrap();
    let members_json: Value = serde_json::from_str(&encryption.decrypt(&members).unwrap()).unwrap();
    assert_eq!(
        members_json["data"]["rust_pending_team_list"]["read"],
        "team_members"
    );
    let opened = Pending::read(&encryption, &members, session, submission).unwrap();
    assert_eq!(opened.read, DirectoryRead::Members);
    assert_eq!(opened.resolution, Some(Resolution::ApprovedMissing));
    assert!(opened.call.input(DirectoryRead::List).is_err());
}
