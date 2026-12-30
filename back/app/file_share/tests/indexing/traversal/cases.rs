#[test]
fn event_launch_cursor_cannot_skip_children_after_a_directory_change() {
    let cursor = json!("original:500");
    assert_eq!(page_offset(&cursor, "original", 501).unwrap(), 500);
    assert!(page_offset(&cursor, "replaced", 501).is_err());
    assert!(page_offset(&cursor, "original", 500).is_err());
    assert_eq!(
        page_offset(&json!("original:499"), "original", 501).unwrap(),
        499
    );
}
