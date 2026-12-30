#[test]
fn file_display_names_preserve_unicode_without_path_components() {
    assert_eq!(display_name("  Cafe\u{301}.png  ").as_deref(), Some("Café.png"));
    for invalid in ["", " . ", "..", "a/b", "a\\b", "a\u{7f}b", "a\nb"] {
        assert!(display_name(invalid).is_none());
        assert!(display_component(invalid).is_none());
    }
    assert_eq!(display_name(&"e\u{301}".repeat(500)), Some("é".repeat(500)));
    assert_eq!(display_name(&"e\u{301}".repeat(512)), Some("é".repeat(512)));
    assert!(display_name(&"é".repeat(513)).is_none());
    assert_eq!(
        display_component(&"e\u{301}".repeat(513)),
        Some("é".repeat(513))
    );
}
