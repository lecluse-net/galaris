use super::*;

#[test]
fn normalizes_inert_editorial_without_copying_executable_markup() {
    let source = "<p>A &amp; B <strong>style</strong></p><ol start=\"3\"><li>Next</li></ol><a href=\"https://example.invalid/a?x=3&amp;y=4\">Reference</a>";
    let normalized = html(source).unwrap();
    assert_eq!(
        normalized,
        "<p>A &amp; B <strong>style</strong></p><ol start=\"3\"><li>Next</li></ol><p><a href=\"https://example.invalid/a?x=3&amp;y=4\" rel=\"noopener noreferrer\">Reference</a></p>"
    );
    assert_eq!(html(&normalized), Some(normalized));
    assert_eq!(html("<p>&nbsp;<br></p>"), Some(String::new()));
    for invalid in [
        "<a href=\"j&#97;vascript:demo\">No</a>",
        "<p onclick=\"demo\">No</p>",
        "<p><script>demo</script></p>",
        "<img src=\"https://example.invalid/pixel\">",
        "<p style=\"background:url(example)\">No</p>",
    ] {
        assert_eq!(html(invalid), None);
    }
}
