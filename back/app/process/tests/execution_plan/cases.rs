#[test]
fn decisions_accept_more_than_a_byte_of_alternatives() {
    let ports: Vec<_> = (0..512).map(|i| format!("option_{i}")).collect();
    let cases = ports.iter().map(|s| (s.as_str(), Some("Valid condition")));
    assert!(!valid_cases(&json!(ports), cases.clone()));
    assert!(valid_cases(
        &json!(ports),
        cases.chain([("fallback", None)])
    ));
}
