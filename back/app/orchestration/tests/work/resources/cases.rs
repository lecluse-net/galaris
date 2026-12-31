#[test]
fn work_resource_replays_legacy_messages_without_private_runtime_state() {
    let work = Uuid::new_v4();
    let file = Uuid::new_v4();
    let row = json!({
        "id":work,"status":"SUCCESS",
        "data":{"awaiting_reply":{},"resolved_by_work_id":work,
            "_agent_run_checkpoint":"private-marker","native_openai":{"endpoint":"private-marker"}},
        "messages":[{
            "service_code":"synthetic","room":{"id":"a / b","endpoint":"private-marker"},
            "sender":{"id":"member","display_name":"Reader"},"text":"See the report",
            "attachments":[
                {"local_id":file,"id":"provider-id","mime_type":"text/plain","size_bytes":12,
                 "uri":"messenger://private-marker","endpoint":"private-marker"},
                {"local_id":file,"name":"Duplicate"},
                {"id":"unknown-provider-id","name":"Untracked"}
            ]
        }]
    });
    let public = snapshot(row.clone()).unwrap();
    assert_eq!(public, snapshot(row).unwrap());
    assert_eq!(public["resource_uri"], format!("galaris://work/{work}"));
    assert_eq!(public["coordination_type"], "await_reply");
    assert_eq!(public["resolved_by_work_id"], json!(work));
    assert!(!public.to_string().contains("private-marker"));
    let message = &public["messages"][0];
    assert_eq!(message["sender_display_name"], "Reader");
    assert_eq!(message["file_ids"], json!([file]));
    assert_eq!(
        message["attachments"],
        json!([{
            "id":file,"uri":format!("synthetic://a%20%2F%20b/{file}"),
            "name":"","mime":"text/plain","size":12,"kind":"other"
        }])
    );
}
