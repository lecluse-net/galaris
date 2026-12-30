use super::*;
use serde_json::json;

#[test]
fn large_sessions_keep_the_primary_dialogue_and_full_directory_results() {
    let id = Uuid::new_v4();
    let call = format!("clé:{}", "a".repeat(501));
    let user = json!({"type":"user","sessionId":id,
        "message":{"role":"user","content":"q".repeat(4 * 1024 * 1024 + 1)}});
    let side = json!({"type":"user","sessionId":id,"isSidechain":true,
        "message":{"role":"user","content":"unrelated-side-message"}});
    let summary = json!({"type":"summary","summary":"discarded-summary"});
    let content = "r".repeat(4_001);
    let tool = json!({"type":"assistant","uuid":Uuid::new_v4(),"sessionId":id,
    "message":{"role":"assistant","content":[
        {"type":"tool_use","id":call,"name":WIRE_NAME,"input":{}}
    ]}});
    let answer = json!({"type":"user","uuid":Uuid::new_v4(),"sessionId":id,
    "message":{"role":"user","content":[
        {"type":"tool_result","tool_use_id":call,"content":content}
    ]}});
    let workspace = super::super::tests::scratch();
    let raw = format!("{user}\n{side}\n{summary}\n{tool}\n{answer}\n");
    write_transcript(&workspace.0, id, &raw).unwrap();
    let saved = TextSession::capture(&workspace.0, id).unwrap();
    assert!(saved.transcript.len() > 4 * 1024 * 1024);
    assert!(!saved.transcript.contains("unrelated-side-message"));
    assert!(!saved.transcript.contains("discarded-summary"));
    let pairs = saved.tools().unwrap();
    assert_eq!(pairs.len(), 1);
    assert_eq!(pairs[0].id, call);
    assert_eq!(pairs[0].content, content);
    assert_eq!(
        saved.transcript,
        project(&saved.transcript, id).unwrap().transcript
    );
}

#[test]
fn continuity_rejects_opaque_blocks_and_foreign_session_ids() {
    let id = Uuid::new_v4();
    let user = json!({"type":"user","uuid":Uuid::new_v4(),"sessionId":id,"message":{"role":"user","content":"Synthetic prompt"}});
    let assistant = json!({"type":"assistant","uuid":Uuid::new_v4(),"sessionId":id,"message":{"role":"assistant",
        "content":[{"type":"text","text":"Synthetic answer"}]}});
    let trace = format!("{user}\n{assistant}\n");
    assert!(project(&trace, id).is_ok());
    assert_eq!(project(&trace, Uuid::new_v4()).unwrap_err(), INVALID);
    let thought = json!({"type":"assistant","uuid":Uuid::new_v4(),"sessionId":id,
        "parentUuid":user["uuid"],"message":{"role":"assistant","content":[
            {"type":"thinking","thinking":"private thought","signature":"private signature"}]}});
    let mut reply = assistant.clone();
    reply["parentUuid"] = thought["uuid"].clone();
    reply["message"]["content"].as_array_mut().unwrap().push(
        json!({"type":"redacted_thinking","data":"private block"}),
    );
    let saved = project(&format!("{user}\n{thought}\n{reply}\n"), id).unwrap();
    assert_eq!(saved.transcript, project(&trace, id).unwrap().transcript);
    assert!(!saved.transcript.contains("private"));
    for kind in ["tool_use", "thinking", "image"] {
        let mut opaque = assistant.clone();
        opaque["message"]["content"][0]["type"] = json!(kind);
        assert_eq!(
            project(&format!("{user}\n{opaque}\n"), id).unwrap_err(),
            INVALID
        );
    }
}

#[test]
fn continuity_requires_exactly_paired_directory_blocks() {
    let id = Uuid::new_v4();
    let user = json!({"type":"user","uuid":Uuid::new_v4(),"sessionId":id,"message":{"role":"user","content":"Synthetic prompt"}});
    let progress = Uuid::new_v4();
    let tool = json!({"type":"assistant","uuid":Uuid::new_v4(),"parentUuid":progress,"sessionId":id,"message":{"role":"assistant",
        "content":[{"type":"tool_use","id":"toolu_saved","name":WIRE_NAME,"input":{"limit":1}}]}});
    let answer = json!({"type":"user","uuid":Uuid::new_v4(),"sessionId":id,"message":{"role":"user",
        "content":[{"type":"tool_result","tool_use_id":"toolu_saved","content":[{"type":"text","text":"Synthetic receipt"}]}]}});
    let progress = json!({"type":"progress","uuid":progress});
    let saved = project(&format!("{user}\n{progress}\n{tool}\n{answer}\n"), id).unwrap();
    assert_eq!(saved.tools[0].id, "toolu_saved");
    assert_eq!(saved.tools[0].arguments["limit"], 1);
    assert_eq!(saved.tools[0].content, "Synthetic receipt");
    let mut lines = saved
        .transcript
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap());
    assert_eq!(lines.next().unwrap()["uuid"], user["uuid"]);
    assert_eq!(lines.next().unwrap()["parentUuid"], user["uuid"]);
    assert_eq!(lines.next().unwrap()["parentUuid"], tool["uuid"]);
    assert!(project(&format!("{user}\n{tool}\n"), id).is_err());
    assert!(project(&format!("{user}\n{tool}\n{answer}\n{tool}\n{answer}\n"), id).is_err());
    let mut mismatched = answer;
    mismatched["message"]["content"][0]["tool_use_id"] = json!("toolu_unrelated");
    assert!(project(&format!("{user}\n{tool}\n{mismatched}\n"), id).is_err());
}
