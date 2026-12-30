#[test]
fn selects_html_only_in_display_order() {
    let text = "Page\n```js\nalert()\n```\n~~~HTML\n<p>A</p>\n~~~\n```htm\n<p>B</p>\n```";
    assert_eq!(block(text, 0).unwrap().trim(), "<p>A</p>");
    assert_eq!(block(text, 1).unwrap().trim(), "<p>B</p>");
    assert_eq!(block(text, 2), None);
    assert_eq!(block("<html>Raw</html>", 0).as_deref(), Some("<html>Raw</html>"));
}
