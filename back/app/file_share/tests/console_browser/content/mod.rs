use super::*;
#[test]
fn ranges_clamp_and_never_serve_a_missing_offset() {
    assert_eq!(parse_range("bytes=2-5", 8), Some((2, 4)));
    assert_eq!(parse_range("bytes=5-500", 8), Some((5, 3)));
    assert_eq!(parse_range("bytes=-3", 8), Some((5, 3)));
    assert_eq!(parse_range("bytes=4-", 8), Some((4, 4)));
    for invalid in [
        "bytes=8-",
        "bytes=-0",
        "bytes=3-2",
        "bytes=0-1,4-5",
        "bytes=+1-3",
    ] {
        assert!(parse_range(invalid, 8).is_none());
    }
}
#[test]
fn active_documents_are_never_rendered_inline_as_html_or_svg() {
    assert_eq!(
        presentation("text/html", true),
        ("text/plain; charset=utf-8", "inline")
    );
    assert_eq!(
        presentation("image/svg+xml", true),
        ("text/plain; charset=utf-8", "inline")
    );
    assert_eq!(
        presentation("text/html", false),
        ("text/html", "attachment")
    );
}
