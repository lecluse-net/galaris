use super::*;

#[test]
fn lab_process_simulation_covers_nested_direct_calls_without_revisiting_graphs() {
    let direct = |target: &str| json!({"kind":"call","config":{"direct_call":true,"process_code":target}});
    let root = json!({"nodes":[
        direct("root"), direct("leaf"),
        {"kind":"call","config":{"process_code":"indirect"}},
        {"kind":"subprocess","body":{"nodes":[direct("leaf"),direct("nested")]}}
    ]});
    let mut seen = HashSet::from(["root".to_owned()]);
    let mut pending = Vec::new();
    enqueue(&root, &mut seen, &mut pending).unwrap();
    assert_eq!(pending, ["leaf", "nested"]);
    let oversized =
        json!({"nodes":(0..501).map(|id|direct(&format!("task{id}"))).collect::<Vec<_>>()});
    enqueue(&oversized, &mut seen, &mut pending).unwrap();
    assert_eq!(pending.len(), 503);
}

#[test]
fn lab_process_simulation_checks_expected_failure_before_expected_output() {
    let success = json!({"status":"success","output":{"total":12}});
    assert_eq!(
        exact_check(&success, &Value::Null, &Value::Null),
        Value::Null
    );
    let expected = json!({"total":12.0});
    assert_eq!(exact_check(&success, &expected, &Value::Null), true);
    let error = json!("out_of_stock");
    assert_eq!(exact_check(&success, &expected, &error), false);
    assert_eq!(
        exact_check(
            &json!({"status":"error","error_code":"out_of_stock"}),
            &expected,
            &error
        ),
        true
    );
    assert_eq!(
        exact_check(
            &json!({"status":"error","error_code":"unrelated"}),
            &expected,
            &error
        ),
        false
    );
    assert!(!equal(
        &json!(9007199254740993_u64),
        &json!(9007199254740992.0)
    ));
}
