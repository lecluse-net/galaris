use super::*;

#[test]
fn continuation_keeps_all_inputs_across_long_messages() {
    let earlier = "é".repeat(6_900);
    let latest = "ø".repeat(10_000);
    let visible = continuation_prompt(Some("Older input"), &[earlier.clone(), latest.clone()]);
    assert!(visible.starts_with("Older input") && visible.ends_with(&latest));
    assert!(visible.contains(&earlier));

    let oversized = "界".repeat(18_001);
    let visible = continuation_prompt(Some(&latest), std::slice::from_ref(&oversized));
    assert!(visible.starts_with(&latest) && visible.ends_with(&oversized));
}
