#[test]
fn contact_bindings_roundtrip_old_receipts_and_pin_carddav_accounts() {
    let legacy = serde_json::json!(["personal", "fixture"]);
    let mut scope: ContactScope = serde_json::from_value(legacy.clone()).unwrap();
    assert!(scope.2.is_none());
    assert_eq!(serde_json::to_value(&scope).unwrap(), legacy);
    scope.2 = Some(vec![1; 32]);
    let stored = serde_json::to_value(&scope).unwrap();
    assert_ne!(stored, legacy);
    assert!(serde_json::from_value::<ContactScope>(stored).unwrap() == scope);
}
