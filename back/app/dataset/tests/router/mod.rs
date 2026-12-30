use super::*;

#[test]
fn explicit_summary_null_is_distinguished_from_an_omitted_update() {
    let omitted: Update = serde_json::from_str(r#"{"expected_lock_version":1}"#).unwrap();
    let clear: Update =
        serde_json::from_str(r#"{"expected_lock_version":1,"summary_content":null}"#).unwrap();
    assert_eq!(omitted.summary_content, None);
    assert_eq!(clear.summary_content, Some(None));
}
