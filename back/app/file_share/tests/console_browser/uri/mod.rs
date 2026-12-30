use super::*;
#[test]
fn console_uri_decodes_once_and_refuses_parent_or_non_console_paths() {
    assert_eq!(
        path("Console://~/rapports/a%23%3F%20%C3%A9.txt").as_deref(),
        Some("~/rapports/a#? é.txt")
    );
    assert_eq!(
        resource("rapports/a#? é.txt", false),
        "console://rapports/a%23%3F%20%C3%A9.txt"
    );
    assert_eq!(path("console://").as_deref(), Some("."));
    assert_eq!(path("console://f/%252e%252e").as_deref(), Some("f/%2e%2e"));
    for bad in [
        "console://f/%2e%2e",
        "console://f%2F..",
        "console://a%5c..",
        "console://a%00",
        "console://a?b",
        "console://a#b",
        "file://readme",
        "console://bad%xx",
    ] {
        assert!(path(bad).is_none(), "{bad}");
    }
    assert!(rename_name("x/y").is_none());
}
