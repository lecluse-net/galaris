#[test]
fn historical_files_keep_local_identity_and_service_uri() {
    let id = Uuid::new_v4();
    let result=normalize(&[
        json!({"file_ids":[id,id],"attachments":[{"id":"provider","mime_type":"text/plain","size_bytes":7}],
            "service_code":"sample","room_external_id":"One / Two"}),
        json!({"sender":{"id":"remote","agent_id":4},"attachments":[{"local_id":id,"uri":"messenger://stale"}]}),
    ]).unwrap();
    assert_eq!(result[0]["file_ids"], json!([id]));
    assert_eq!(
        result[0]["attachments"][0]["uri"],
        format!("sample://One%20%2F%20Two/{id}")
    );
    assert_eq!(result[0]["attachments"][0]["size"], 7);
    assert_eq!(result[1]["sender_is_ai"], true);
    assert_eq!(result[1]["attachments"][0]["uri"], "");
}
