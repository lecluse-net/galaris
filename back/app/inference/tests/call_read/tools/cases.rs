#[test]
fn supervised_tool_details_preserve_large_results_and_redact_private_values() {
    use serde_json::json;
    let operation = Uuid::new_v4();
    let arguments = serde_json::Map::from_iter([
        ("path".into(), json!("report")),
        ("password".into(), json!("synthetic")),
    ]);
    let mut tools = json!([
        {"id":operation,"name":"file_read","type":"function","status":"completed"},
        {"id":operation,"name":"file_read","type":"function","status":"rejected"},
        {"id":Uuid::new_v4(),"name":"file_read","type":"function","status":"completed"}
    ]);
    let length = 8 * 1024 * 1024 + 1;
    let content = json!({"text":"x".repeat(length), "password":"synthetic"});
    attach_visible(
        &mut tools,
        operation,
        "file_read",
        arguments.clone(),
        false,
        content,
    );
    assert_eq!(tools[0]["result"]["text"].as_str().unwrap().len(), length);
    assert_eq!(tools[0]["result"]["password"], "[redacted]");
    assert_eq!(
        tools[0]["arguments"],
        json!({"path":"report","password":"[redacted]"})
    );
    assert!(tools[1].get("result").is_none());
    attach_visible(
        &mut tools,
        operation,
        "file_read",
        arguments,
        true,
        json!("sensitive diagnostic"),
    );
    assert_eq!(tools[1]["result"], json!({"error":"Tool call rejected."}));
    assert_eq!(tools[1]["arguments"], json!({}));
    assert!(tools[2].get("result").is_none());
}
