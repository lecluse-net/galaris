#[test]
fn shortcuts_never_forward_credentials_or_non_https_targets() {
    assert_eq!(
        target(b"[InternetShortcut]\nURL=https://example.invalid/path").as_deref(),
        Some("https://example.invalid/path")
    );
    let mut shortcut = vec![0xff; 16_001];
    shortcut.extend_from_slice(b"\r\nURL=https://example.invalid/after-comment");
    assert_eq!(
        target(&shortcut).as_deref(),
        Some("https://example.invalid/after-comment")
    );
    assert_eq!(target(b"URL=https://example.invalid/bad\xff"), None);
    assert_eq!(target(b"URL=http://example.invalid/"), None);
    assert_eq!(target(b"URL=https://name:secret@example.invalid/"), None);
}
