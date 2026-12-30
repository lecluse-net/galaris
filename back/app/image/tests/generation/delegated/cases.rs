#[cfg(test)]
#[test]
fn references_keep_order_duplicates_and_json_encoded_lists() {
    let expected = vec!["file://synthetic".to_owned(); 17];
    let direct = json!({"attachments":expected});
    let encoded = json!({"attachments":direct["attachments"].to_string()});
    assert_eq!(sources(&direct).unwrap(), expected);
    assert_eq!(sources(&encoded).unwrap(), expected);
    assert!(sources(&json!({"attachments":[17]})).is_err());
}
