use super::*;
#[test]
fn snapshots_and_matching_preserve_unicode_order_and_common_characters() {
    assert_eq!(name_key("  STRAẞE   Élise  "), "strasse elise");
    assert_eq!(
        canonical(&json!({"é": ["a,b"], "a": false})),
        r#"{"a": false, "é": ["a,b"]}"#
    );
    assert_eq!(similarity("tide", "diet"), 0.25);
    assert_eq!(similarity("diet", "tide"), 0.5);
    assert_eq!(
        similarity(&"aa".repeat(100), &format!("b{}", "a".repeat(200))),
        0.
    );
}
