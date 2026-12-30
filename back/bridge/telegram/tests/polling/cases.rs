#[test]
fn media_reference_cannot_leave_the_verified_bot_path() {
    let root = Url::parse("https://bot.example.invalid/bot1:synthetic").unwrap();
    let media = media_endpoint(&root, "photos/image.jpg").unwrap();
    assert_eq!(media.path(), "/file/bot1:synthetic/photos/image.jpg");
    for path in [
        "https://outside.invalid/file",
        "/absolute",
        "../private",
        "dir/%2e%2e/item",
        "a//b",
    ] {
        assert!(media_endpoint(&root, path).is_none());
    }
}
