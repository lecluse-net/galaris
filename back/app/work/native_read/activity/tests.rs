use super::*;

#[test]
fn reconnect_ignores_attempts_and_runtime_activity_from_another_generation() {
    let run = Uuid::new_v4();
    let mut row = json!({"run_id":run,"latest_attempt":{"id":Uuid::new_v4()},
        "_live":{"attempt_id":Uuid::new_v4(),"run_id":run,"last_activity_at":"2026-03-01T10:00:10Z","result":{}},
        "_runtime":{"run_id":Uuid::new_v4(),"at":"2026-03-01T10:00:11Z"},
        "last_activity_at":"2026-03-01T10:00:00Z"});
    project(&mut row);
    assert!(row["live"].is_null());
    assert_eq!(row["last_activity_at"], "2026-03-01T10:00:00Z");
}

#[test]
fn embedded_tool_activity_exposes_only_public_outcomes() {
    let mut row = json!({"run_id":Uuid::new_v4(),"latest_attempt":{"id":Uuid::new_v4()},
        "_effects":[{"operation_id":Uuid::new_v4(),"tool_name":"file_read","rejected":true,
            "arguments":{"uri":"private"},"result":"private","error":"private"},
            {"operation_id":Uuid::new_v4(),"tool_name":"file_list","rejected":false,
             "result":"private"}],
        "last_activity_at":"2026-03-01T10:00:00Z"});
    project(&mut row);
    let messages = &row["live"]["result"]["messages"];
    assert_eq!(messages[0]["tool_name"], "file_read");
    assert_eq!(messages[0]["success"], false);
    assert_eq!(messages[0]["tool_result"]["error"], "Tool call rejected.");
    assert_eq!(messages[1]["success"], true);
    assert!(messages[1]["tool_result"].is_null());
    assert!(!row["live"].to_string().contains("private"));
}

#[test]
fn operational_diagnostics_do_not_approve_uncertain_effects() {
    let mut row = json!({"phase":"EXEC","_leased":true,"_operations":{
        "identity":true,"driver":"internal","checkpoint":{"schema_version":1,
            "runtime_run_id":"sample","driver_code":"internal","status":"running",
            "data":{"version":5,"resume_safe":true,"effects":[{"status":"started","tool_name":"file_write"}]}}}});
    let mut safe = row.clone();
    safe["_operations"]["checkpoint"]["data"]["effects"][0]["status"] = "completed".into();
    operations::annotate(&mut safe);
    assert_eq!(safe["operational"]["amendable"], true);
    operations::annotate(&mut row);
    assert_eq!(row["operational"]["amendable"], false);
    assert_eq!(row["operational"]["operational_state"], "RUNNING");
    assert!(row["operational"]["amend_blocker"].is_string());
}

#[test]
fn child_questions_keep_response_and_process_references() {
    let process = Uuid::new_v4();
    let resolved = Uuid::new_v4();
    let mut row = json!({"phase":"PLAN","_operations":{"children":[{"id":Uuid::new_v4(),
        "objective":"<p>Ready?</p>","marker":{"kind":"process","run_id":process,"process_label":"Sample"},
        "resolved_by":resolved}]}, "_reasons":["plan"]});
    operations::annotate(&mut row);
    let status = &row["operational"];
    assert_eq!(status["operational_state"], "WAITING");
    assert_eq!(status["waits"][0]["kind"], "PROCESS");
    assert_eq!(status["waits"][0]["process_run_id"], json!(process));
    assert_eq!(status["waits"][0]["response_work_id"], json!(resolved));
    assert_eq!(status["waits"][0]["question"], "Ready?");
    assert_eq!(status["waits"][1]["kind"], "PLAN_STEP");
}

#[test]
fn live_payloads_and_previews_keep_complete_redacted_content() {
    let long = "é".repeat(9000);
    let prefix = "key".repeat(90);
    let mut payload = json!({"access_token":"synthetic-sensitive","text":long});
    let mut nested = json!({"token":"synthetic-sensitive","result":"visible"});
    for _ in 0..10 {
        nested = json!([nested]);
    }
    for index in 0..70 {
        payload[format!("{prefix}-{index}")] = json!(index);
    }
    payload["rows"] = json!(vec![nested; 65]);
    let preview = checkpoints::preview(payload);
    assert_eq!(preview["text"], long);
    assert_eq!(preview["access_token"], "[REDACTED]");
    assert!(!preview.to_string().contains("synthetic-sensitive"));
    for index in 0..70 {
        assert_eq!(preview[format!("{prefix}-{index}")], index);
    }
    let mut item = &preview["rows"][64];
    for _ in 0..10 {
        item = &item[0];
    }
    assert_eq!(item["result"], "visible");
    assert_eq!(item["token"], "[REDACTED]");
    let live = project_live(
        json!({"result":{"prompt":"private","system_prompt":"private",
        "metadata":{"internal":"private"},"messages":[{"native_session_ref":"private",
            "content":long,"tool_arguments":{"password":"private","body":long}}]}}),
    );
    assert!(!live.to_string().contains("private"));
    assert_eq!(
        live["result"]["messages"][0]["tool_arguments"]["password"],
        "[REDACTED]"
    );
    assert_eq!(live["result"]["messages"][0]["content"], long);
    assert_eq!(
        live["result"]["messages"][0]["tool_arguments"]["body"],
        long
    );
}
