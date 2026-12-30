#[test]
fn browser_refusals_require_a_matching_operation_status_and_code() {
    let missing = br#"{"error":{"code":"session_not_found"}}"#;
    let dns = br#"{"error":{"code":"dns_failed"}}"#;
    let busy = br#"{"error":{"code":"capacity_reached"}}"#;
    let gateway = StatusCode::BAD_GATEWAY;
    let absent = StatusCode::NOT_FOUND;
    assert_eq!(refusal("action", "content", absent, missing), Some("session_not_found"));
    assert_eq!(refusal("open", "", gateway, dns), Some("dns_failed"));
    assert_eq!(refusal("action", "navigate", gateway, dns), Some("dns_failed"));
    assert_eq!(refusal("open", "", StatusCode::SERVICE_UNAVAILABLE, busy), Some("capacity_reached"));
    assert_eq!(refusal("action", "click", gateway, dns), None);
    assert_eq!(refusal("action", "navigate", gateway, br#"{"error":{"code":"browser_failed"}}"#), None);
    assert_eq!(refusal("action", "navigate", gateway, missing), None);
    assert_eq!(refusal("action", "content", absent, b"Not found"), None);
}

#[test]
fn offline_transport_honors_the_render_timeout() {
    assert_eq!(offline_timeout(None), Some(Duration::from_secs(40)));
    assert_eq!(offline_timeout(Some("")), Some(Duration::from_secs(40)));
    assert_eq!(offline_timeout(Some("0")), None);
    assert_eq!(offline_timeout(Some("2.5")), Some(Duration::from_millis(2500)));
}
