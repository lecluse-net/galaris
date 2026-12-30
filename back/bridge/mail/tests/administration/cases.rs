#[test]
fn configured_mail_delays_are_only_limited_by_the_timer_representation() {
    assert_eq!(wire_number(Some("100_000".into()), 30), Ok(100_000));
    assert_eq!(wire_number(None, 30), Ok(30));
    assert_eq!(
        wire_number(Some("bad".into()), 30),
        Err(Failure::Configuration)
    );
}
