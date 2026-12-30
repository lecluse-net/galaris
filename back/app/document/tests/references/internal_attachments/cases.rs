#[test]
fn attachment_preserves_long_provider_uris_and_requires_a_descriptor() {
    let uri = format!("synthetic://resources/{}", "a".repeat(4097));
    let entry = available_descriptor(json!({"uri":uri})).unwrap();
    assert_eq!(entry, json!({"uri":uri,"available":true}));
    for malformed in [json!({}), json!({"uri":""}), json!({"uri":123})] {
        assert!(available_descriptor(malformed).is_err());
    }
}
