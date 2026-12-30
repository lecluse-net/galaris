#[test]
fn encrypted_joined_rooms_only_block_their_configured_scope() {
    let snapshot =
        json!({"rooms":{"join":{"!private":{"state":{"events":[{"type":"m.room.encryption"}]}}}}});
    assert!(encrypted(&snapshot, &[]));
    assert!(!encrypted(&snapshot, &["!public"]));
}

#[test]
fn media_locator_is_not_an_http_target() {
    assert_eq!(
        locator("mxc://matrix.example.invalid:8448/abc"),
        Some(("matrix.example.invalid:8448", "abc"))
    );
    for input in [
        "https://example.invalid/a",
        "mxc://user@host/file",
        "mxc://host/../file",
        "mxc://host/%2f",
        "mxc://host/item?token=1",
    ] {
        assert!(locator(input).is_none());
    }
}
