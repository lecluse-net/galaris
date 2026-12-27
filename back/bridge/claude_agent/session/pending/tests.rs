use super::*;

mod official;

const CALL: &str = "toolu_synthetic_pending";

#[test]
fn incomplete_transcript_waits_but_an_unrelated_approval_cannot_resume() {
    let workspace = crate::bridge::claude_agent::tests::scratch();
    let id = Uuid::new_v4();
    let (arguments, rows) = fixture(id);
    let pending = |args: &Map<String, Value>| {
        PendingToolSession::capture_ready(&workspace.0, id, DirectoryRead::List, CALL, args)
    };
    assert!(pending(&arguments).unwrap().is_none());
    let raw = encode_rows(&rows);
    write_transcript(&workspace.0, id, &format!("{}\n{{", rows[0])).unwrap();
    assert!(pending(&arguments).unwrap().is_none());
    let path = super::super::transcript_path(&workspace.0, id);
    std::fs::write(&path, &raw).unwrap();
    assert!(pending(&Map::new()).is_err());
    let capture = pending(&arguments).unwrap().unwrap();
    let text = "r".repeat(4_001);
    let continuation = capture
        .resolve(CALL, &arguments, ToolDecision::Approved(&text))
        .unwrap();
    let (_, last) = last_row(&continuation.transcript).unwrap();
    assert_eq!(last["message"], result_message(CALL, &text, false));
    std::fs::write(path, "{bad-json}\n").unwrap();
    assert!(pending(&arguments).is_err());
}

fn fixture(id: Uuid) -> (Map<String, Value>, Vec<Value>) {
    let arguments = json!({"search":"Équipe synthétique"})
        .as_object()
        .unwrap()
        .clone();
    let user = Uuid::new_v4();
    let rows = vec![
        json!({"uuid":user,"sessionId":id,"type":"user","parentUuid":null,
            "timestamp":"2026-12-06T19:11:01.000Z","version":"2.1.328",
            "message":{"role":"user","content":"Recherche cette équipe."}}),
        json!({"uuid":Uuid::new_v4(),"sessionId":id,"type":"assistant","parentUuid":user,
            "timestamp":"2026-12-06T19:11:02.000Z","version":"2.1.328",
            "message":{"type":"message","id":"msg_synthetic","role":"assistant",
                "model":"claude-sonnet-4-6","stop_reason":"tool_use","stop_sequence":null,
                "usage":{"input_tokens":11,"output_tokens":4},"content":[{
            "type":"tool_use","name":WIRE_NAME,"id":CALL,"input":arguments,
        }]}}),
    ];
    (arguments, rows)
}

#[test]
fn capsule_replaces_the_exact_pending_result_without_making_it_regular_history() {
    let id = Uuid::new_v4();
    let (arguments, mut rows) = fixture(id);
    let result_id = Uuid::new_v4();
    rows.push(
        json!({"uuid":result_id,"sessionId":id,"type":"user","parentUuid":rows[1]["uuid"],
        "message":result_message(CALL, "SDK placeholder payload", true)}),
    );
    let capture = PendingToolSession::from_raw(&encode_rows(&rows), id, CALL, &arguments).unwrap();
    assert!(project(&capture.transcript, id).is_err());
    assert!(!capture.transcript.contains("SDK placeholder payload"));
    assert!(capture.prior_tools(CALL, &arguments).unwrap().is_empty());
    let round_trip =
        serde_json::from_str::<PendingToolSession>(&serde_json::to_string(&capture).unwrap())
            .unwrap();
    for (decision, expected, is_error) in [
        (
            ToolDecision::Approved("{\"items\":[]}"),
            "{\"items\":[]}",
            false,
        ),
        (ToolDecision::Denied, DENIED, true),
    ] {
        let continuation = round_trip.resolve(CALL, &arguments, decision).unwrap();
        assert_eq!(continuation.id, id);
        assert_eq!(continuation.historical_tool_ids, [CALL]);
        let (prefix, row) = last_row(&continuation.transcript).unwrap();
        let (_, assistant) = last_row(&format!("{prefix}\n")).unwrap();
        assert_eq!(assistant["message"]["content"][0]["id"], CALL);
        assert_eq!(row["uuid"], json!(result_id));
        assert_eq!(row["parentUuid"], assistant["uuid"]);
        assert_eq!(row["message"], result_message(CALL, expected, is_error));
    }
}

#[test]
fn captures_only_an_exact_terminal_directory_call() {
    let id = Uuid::new_v4();
    let (arguments, mut rows) = fixture(id);
    let open = encode_rows(&rows);
    let capture = PendingToolSession::from_raw(&open, id, CALL, &arguments).unwrap();
    let denied = capture
        .resolve(CALL, &arguments, ToolDecision::Denied)
        .unwrap();
    assert_eq!(denied.historical_tool_ids, [CALL]);
    assert!(
        capture
            .resolve("other", &arguments, ToolDecision::Denied)
            .is_err()
    );
    assert!(PendingToolSession::from_raw(&open, Uuid::new_v4(), CALL, &arguments).is_err());
    assert!(PendingToolSession::from_raw(&open, id, CALL, &Map::new()).is_err());
    rows[1]["message"]["content"]
        .as_array_mut()
        .unwrap()
        .insert(
            0,
            json!({
                "type":"tool_use","name":WIRE_NAME,"id":"toolu_other","input":{},
            }),
        );
    assert!(PendingToolSession::from_raw(&encode_rows(&rows), id, CALL, &arguments).is_err());
}

#[test]
fn members_capsule_binds_its_version_and_missing_team_result() {
    let id = Uuid::new_v4();
    let (_, mut rows) = fixture(id);
    let arguments = json!({"team_id":17,"kind":"user","limit":1})
        .as_object()
        .unwrap()
        .clone();
    let read = DirectoryRead::Members;
    rows[1]["message"]["content"][0]["name"] = json!(read.wire_name());
    rows[1]["message"]["content"][0]["input"] = json!(arguments);
    let raw = encode_rows(&rows);
    let saved = PendingToolSession::from_raw_for(&raw, id, read, CALL, &arguments).unwrap();
    let serialized = serde_json::to_value(&saved).unwrap();
    assert_eq!(serialized["format"], "team_members_v1");
    assert!(project(&saved.transcript, id).is_err());
    assert!(PendingToolSession::from_raw(&raw, id, CALL, &arguments).is_err());
    let mut legacy = serialized.clone();
    legacy.as_object_mut().unwrap().remove("format");
    let legacy: PendingToolSession = serde_json::from_value(legacy).unwrap();
    assert!(
        legacy
            .resolve(CALL, &arguments, ToolDecision::Denied)
            .is_err()
    );

    let restored = saved
        .resolve(CALL, &arguments, ToolDecision::TeamNotFound)
        .unwrap();
    assert_eq!(restored.id, id);
    assert_eq!(restored.read(), read);
    assert_eq!(restored.historical_tool_ids, [CALL]);
    let (_, row) = last_row(&restored.transcript).unwrap();
    assert_eq!(
        row["message"],
        result_message(CALL, TEAM_NOT_FOUND_MESSAGE, true)
    );
    let entry = ToolHistoryEntry {
        id: CALL.into(),
        arguments,
        content: TEAM_NOT_FOUND_MESSAGE.into(),
        is_error: true,
    };
    assert_ne!(
        restored.commitment(),
        tool_history_commitment(std::slice::from_ref(&entry)).unwrap()
    );
    assert_eq!(
        restored.commitment(),
        tool_history_commitment_for(&[entry], read).unwrap()
    );
}

#[test]
fn same_arguments_cannot_rebind_agent_approval_to_team_members() {
    let id = Uuid::new_v4();
    let (_, mut rows) = fixture(id);
    let args = json!({"team_id":17,"limit":1}).as_object().unwrap().clone();
    let read = DirectoryRead::Agents;
    rows[1]["message"]["content"][0]["name"] = json!(read.wire_name());
    rows[1]["message"]["content"][0]["input"] = json!(args);
    let raw = encode_rows(&rows);
    let saved = PendingToolSession::from_raw_for(&raw, id, read, CALL, &args).unwrap();
    let approved = saved
        .resolve(CALL, &args, ToolDecision::Approved("synthetic"))
        .unwrap();
    assert_eq!(approved.read(), read);
    assert!(
        saved
            .resolve(CALL, &args, ToolDecision::TeamNotFound)
            .is_err()
    );
    let mut changed = serde_json::to_value(saved).unwrap();
    changed["format"] = json!("team_members_v1");
    let changed: PendingToolSession = serde_json::from_value(changed).unwrap();
    assert!(
        changed
            .resolve(CALL, &args, ToolDecision::Approved("synthetic"))
            .is_err()
    );
}
