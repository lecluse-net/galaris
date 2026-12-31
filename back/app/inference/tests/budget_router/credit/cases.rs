#[test]
fn amounts_do_not_round_into_a_different_credit() {
    for (input, expected) in [
        ("1e-6", "0.000001"),
        ("999999.999999", "999999.999999"),
        ("000.05000000", "0.050000"),
        ("10e-7", "0.000001"),
    ] {
        assert_eq!(money(&json!(input), true).unwrap(), expected);
    }
    for input in ["0", "-1", "1e-7", "1e6", "1e30000", "1.0000001", "NaN", ""] {
        assert!(money(&json!(input), true).is_err());
    }
    assert!(money(&json!(0), false).is_ok());
}
