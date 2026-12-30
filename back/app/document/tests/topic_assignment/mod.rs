use super::*;

#[test]
fn group_keyword_can_be_removed_or_replaced_case_insensitively() {
    let words = vec!["Straße".to_owned(), "keep".to_owned(), "EXTRA".to_owned()];
    let updated = move_keywords(
        words.clone(),
        TopicKeywordMove {
            from: Some("STRASSE"),
            to: Some("Extra"),
            clear: false,
        },
    )
    .ok()
    .unwrap();
    assert_eq!(updated.0, ["keep", "Extra"]);
    let cleared = move_keywords(
        words,
        TopicKeywordMove {
            from: None,
            to: None,
            clear: true,
        },
    )
    .ok()
    .unwrap();
    assert!(cleared.0.is_empty());
}
