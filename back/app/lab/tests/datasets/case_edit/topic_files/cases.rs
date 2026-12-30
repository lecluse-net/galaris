#[test]
fn legacy_topic_files_validate_only_identifiable_attachments() {
    use serde_json::json;
    let save = |message: Value| {
        let input = serde_json::from_value(
            json!({"variable_value":["ok"],"context":{"message_context":[message]}}),
        )
        .unwrap();
        super::validate(
            "topic_classification",
            input,
            json!({"topics":[null]}),
            &Value::Null,
        )
    };
    let id = Uuid::new_v4();
    assert!(save(json!({"attachments":[{}],"file_ids":["provider-key"]})).is_ok());
    assert!(save(json!({"attachments":[{"id":id,"size":"bad"}]})).is_err());
    assert!(save(json!({"file_ids":[id],"attachments":[{"size_bytes":"bad"}]})).is_err());
    assert!(
        save(json!({"attachments":[{"local_id":id,"size_bytes":"10","mime_type":"text/plain"}]}))
            .is_ok()
    );
}
