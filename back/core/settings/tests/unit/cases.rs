#[test]
fn remote_control_preserves_defaults_and_explicit_overrides() {
    assert_eq!(control_duration(Some(""), 8), Some(Duration::from_secs(8)));
    assert_eq!(control_duration(None, 30), Some(Duration::from_secs(30)));
    assert_eq!(control_duration(Some(" 90 "), 8), Some(Duration::from_secs(90)));
    assert_eq!(control_duration(Some("0"), 8), None);
}
