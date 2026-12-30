#[test]
fn legacy_owner_survives_delegation_and_corrupt_scopes_fail_closed() {
    let root = Uuid::new_v4();
    let mut metadata = json!({"source_work_id":root,"delivery_owner_task_id":root,
        "requirements":[{"key":"demand","instruction":"Synthetic","source_reference":"sample://root"}]});
    let result = inherited(&metadata).unwrap();
    assert_eq!(result["delivery_owner_work_id"], json!(root));
    assert_eq!(result["revision"], 1);
    metadata["requirements"] = json!([]);
    assert!(matches!(inherited(&metadata), Err(LaunchError::Conflict)));
}
