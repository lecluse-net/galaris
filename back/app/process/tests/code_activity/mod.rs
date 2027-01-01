use super::*;

#[test]
fn activity_files_keep_local_identity_and_exclude_provider_uris() {
    let local = format!(
        "galaris://processes/runs/{}/attachments/{}",
        Uuid::new_v4(),
        Uuid::new_v4()
    );
    let next = format!("file://{}", Uuid::new_v4());
    let source = json!({"native_import":true,"files":[{"uri":"private://original","attachment_uri":local,"description":"Report"}]});
    let data =
        json!({"file":{"type":"File","value":local},"doc":{"type":"Document","value":next}});
    let list = input_files(&source, &json!({}), data.as_object().unwrap());
    assert_eq!(
        json!(list),
        json!([{"uri":local,"description":"Report"},{"uri":next,"description":""}])
    );
    assert_eq!(output_files(&json!({"output_files":list})).unwrap(), list);
    assert!(output_files(&json!({"output_files":[{"uri":next,"agent":4}]})).is_none());
    assert!(output_files(&json!({"output_files":[{"uri":null}]})).is_none());
}
