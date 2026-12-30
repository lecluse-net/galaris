#[test]
fn process_n8n_reports_distinguish_reachability_authentication_and_configuration() {
    let headers = HeaderMap::new();
    let ok = report(&headers, Ok(2));
    assert!(ok.message.contains('2') && ok.reachable && ok.authenticated);
    assert_eq!(ok.cancel_mode, "best_effort");
    let refused = report(&headers, Err("unauthorized"));
    assert!(refused.reachable && !refused.authenticated);
    let offline = report(&headers, Err("engine_unreachable"));
    assert!(!offline.reachable && offline.authenticated);
    assert_eq!(
        report(&headers, Err("missing_url")).details,
        ["not_configured"]
    );
}
