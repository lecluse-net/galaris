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

#[test]
fn runner_requires_dedicated_tls_credentials_and_receipts_bound_to_the_invocation() {
    let token = "x".repeat(32);
    for bad in ["http://runner", "https://user@runner", "https://runner/path",
        "https://runner?query", "https://runner#fragment", "https://runner:0"] {
        assert!(Runner::new(bad, token.clone()).is_none());
    }
    assert!(Runner::new("https://runner", " ".repeat(32)).is_none());
    assert!(Runner::new("https://runner:8443/", token).is_some());
    let id = Uuid::new_v4();
    let mut receipt = json!({"invocation_id":id,"status":"success","stopped":true,"result":{"output":{}}});
    let read = |key| observation(key, receipt.to_string().as_bytes());
    assert!(matches!(read(id), Observation::Stopped(Some(_))));
    assert!(matches!(read(Uuid::new_v4()), Observation::Invalid));
    receipt["stopped"] = json!(false);
    assert!(matches!(observation(id, receipt.to_string().as_bytes()), Observation::Invalid));
}
