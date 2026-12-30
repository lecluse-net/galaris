#[test]
fn graph_media_credentials_stay_on_graph_or_the_https_media_origin() {
    let graph = Url::parse("https://graph.example.invalid/v20.0/123").unwrap();
    assert!(
        media_url(
            &graph,
            "https://lookaside.facebook.com/whatsapp_business/attachments/?id=123"
        )
        .is_some()
    );
    assert!(media_url(&graph, "https://graph.example.invalid/media").is_some());
    for candidate in [
        "https://lookaside.facebook.com.outside.invalid/media",
        "http://lookaside.facebook.com/media",
        "https://user@graph.example.invalid/media",
        "https://elsewhere.invalid/data",
    ] {
        assert!(media_url(&graph, candidate).is_none());
    }
}
