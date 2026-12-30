#[test]
fn web_preview_uses_canonical_public_references_and_only_exact_video_hosts() {
    for uri in [
        "http://example.org/",
        "https://127.0.0.1/",
        "https://[::1]/",
        "https://a:b@example.org/",
        "https://example.org/#ignored",
    ] {
        assert!(web(uri).is_none());
    }
    for uri in [
        "https://youtu.be/abcd1234_-A",
        "https://www.youtube.com/watch?v=abcd1234_-A",
        "https://music.youtube.com/shorts/abcd1234_-A",
    ] {
        assert_eq!(youtube(&web(uri).unwrap()).as_deref(), Some("abcd1234_-A"));
    }
    for uri in [
        "https://youtu.be/short",
        "https://not-youtube.com/watch?v=abcd1234_-A",
        "https://example.org/",
    ] {
        assert_eq!(youtube(&web(uri).unwrap()), None);
    }
}
