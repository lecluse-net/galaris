use super::*;

#[tokio::test]
async fn external_launch_retains_business_input_and_uses_stable_file_identity() {
    crate::subscribe_process_events();
    let request: Request = serde_json::from_value(json!({
        "agent_id":"42", "workflow_id":"A-1", "wait_for_completion":"yes",
        "input":{"nested":{"z":"é","a":[true,null]}, "n":1e-7},
        "authorization_permit":"ignored", "service_code":"other",
        "files":[{"uri":"document://synthetic","download_url":"ignored"}]
    }))
    .unwrap();
    request.validate_external().unwrap();
    assert!(request.wait_for_completion);
    assert_eq!(request.runtime, "internal");
    let mut files = [
        json!({"uri":"document://synthetic","runtime":"internal","size":12,
                           "id":"a", "download_url":"https://example.invalid/a"}),
    ];
    let snapshot = request.snapshot("Synthetic", &files);
    assert_eq!(snapshot["input"], request.input);
    assert_eq!(snapshot["service_code"], "n8n");
    assert_eq!(snapshot["files"][0]["id"], "a");
    assert!(
        !snapshot
            .as_object()
            .unwrap()
            .contains_key("authorization_permit")
    );
    let hash = request.fingerprint(42, &files).await.unwrap();
    assert_eq!(
        hash,
        "6aae6e2c9a8a53e853d8181bb8df3d32fec076012c92f93593b19bf2bb749463"
    );
    files[0]["id"] = json!("b");
    files[0]["download_url"] = json!("https://example.invalid/b");
    assert_eq!(request.fingerprint(42, &files).await.unwrap(), hash);
    files[0]["size"] = json!(13);
    assert_ne!(request.fingerprint(42, &files).await.unwrap(), hash);
}

#[test]
fn external_launch_accepts_explicit_keys_and_rejects_native_only_bindings() {
    let body = json!({"workflow_id":"flow", "agent_id":4});
    let parse = serde_json::from_value::<Request>;
    assert_eq!(parse(body.clone()).unwrap().input, json!({}));
    for key in [
        "calendar-trigger:",
        "bpmn-message:",
        "bpmn-signal:",
        "bpmn-parallel-start:",
        "goal-cycle:",
    ] {
        let mut request = body.clone();
        request["idempotency_key"] = json!(key.repeat(100));
        assert!(parse(request).unwrap().validate_external().is_ok());
    }
    for mut field in [
        json!({"input":[]}),
        json!({"input":null}),
        json!({"files":[{"uri":""}]}),
        json!({"actor_assignments":{"reviewer":2}}),
        json!({"start_event_id":"entry"}),
    ] {
        field
            .as_object_mut()
            .unwrap()
            .extend(body.as_object().unwrap().clone());
        assert!(!parse(field).is_ok_and(|r| r.validate_external().is_ok()));
    }
}
