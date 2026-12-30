#[test]
fn legacy_endpoint_cannot_redirect_service_credentials() {
    let base = reqwest::Url::parse("https://mcp.invalid/sse").unwrap();
    assert_eq!(
        same_origin(&base, "/rpc?id=1").unwrap().as_str(),
        "https://mcp.invalid/rpc?id=1"
    );
    for path in [
        "https://other.invalid/rpc",
        "//other.invalid",
        "http://mcp.invalid/rpc",
        "https://mcp.invalid:444/rpc",
        "https://someone@mcp.invalid",
    ] {
        assert!(same_origin(&base, path).is_none());
    }
}
