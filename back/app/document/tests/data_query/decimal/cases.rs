#[test]
fn arithmetic_keeps_long_coefficients_and_compares_distant_scales() {
    let n: Value = serde_json::from_str(&"9".repeat(5_001)).unwrap();
    let large: Value = serde_json::from_str("1e6000").unwrap();
    let small: Value = serde_json::from_str("1e-6001").unwrap();
    assert_eq!(compare(&n, &large).unwrap(), Ordering::Less);
    assert_eq!(compare(&small, &json!(0)).unwrap(), Ordering::Greater);
    assert_eq!(compare(&json!(-1), &small).unwrap(), Ordering::Less);
    let mut out = json!({});
    aggregate("sum", &[&n, &json!(1)], &mut out).unwrap();
    assert_eq!(out["value"], format!("1{}", "0".repeat(5_001)));
}
