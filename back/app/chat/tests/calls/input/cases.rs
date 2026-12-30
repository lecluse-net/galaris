#[test]
fn browser_calls_accept_large_ice_batches_and_keep_single_candidate_clients() {
    use serde_json::json;
    let valid = |v| serde_json::from_value::<Candidates>(v).is_ok_and(|c| c.validated().is_ok());
    let candidate = json!({"candidate":"candidate:1 1 udp 1 192.0.2.3 50000 typ host","sdp_mid":"0","sdp_m_line_index":0});
    assert!(valid(candidate.clone()));
    assert!(valid(json!({"candidates":[candidate,{}]})));
    assert!(valid(json!({"candidates":vec![json!({});51]})));
    assert!(valid(
        json!({"sdp_m_line_index":1025,"sdp_mid":"a".repeat(129)})
    ));
    assert!(valid(json!({"candidates":[]})));
    for args in [
        json!({"candidates":[{}],"candidate":null}),
        json!({"candidate":"candidate:"}),
        json!({"candidate":"candidate:a\nb"}),
    ] {
        assert!(!valid(args));
    }
}
