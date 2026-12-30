#[test]
fn counter_operands_do_not_depend_on_rust_call_depth() {
    let source = format!(
        "{}$loopCounter + 2{} > 1",
        "(".repeat(20000),
        ")".repeat(20000)
    );
    assert!(counter_condition(&source));
    assert!(!counter_condition(&source[1..]));
    assert!(!counter_condition("($loopCounter + ) > 1"));
}
