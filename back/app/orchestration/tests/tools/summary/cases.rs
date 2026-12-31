#[test]
fn old_summary_receipts_verify_only_with_their_exact_registered_fields() {
    let v2 = StructuredOutputSpec::specification(
        "galaris.memory.summary/v2",
        StructuredMode::Prompted,
        Default::default(),
    )
    .unwrap();
    let v1 = StructuredOutputSpec::specification(
        "galaris.memory.summary/v1",
        StructuredMode::Prompted,
        Default::default(),
    )
    .unwrap();
    let current = json!({
        "prompt":"synthetic", "output":{"kind":"registered","spec":v2},
        "api_request":{"output":v2},"parameters":{"max_output_tokens":null}
    });
    let mut old = json!({
        "prompt":"synthetic", "output":{"kind":"registered","spec":v1},
        "api_request":{"output":v1},"parameters":{"max_output_tokens":2500}
    });
    assert!(matches_memory_summary_input(&current, &current));
    assert!(matches_memory_summary_input(&old, &current));
    old["prompt"] = json!("different");
    assert!(!matches_memory_summary_input(&old, &current));
    old["prompt"] = json!("synthetic");
    old["api_request"]["output"] = json!(v2);
    assert!(!matches_memory_summary_input(&old, &current));
}
