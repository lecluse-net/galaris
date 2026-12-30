#[test]
fn collectors_share_available_memory_and_recover_after_release() {
    let mut budget = Budget::default();
    assert!(budget.claim(60, || 100));
    assert!(!budget.claim(50, || 100));
    assert!(budget.claim(10, || 100));
    assert!(!budget.claim(usize::MAX, || usize::MAX));
    budget.release(60);
    assert!(budget.claim(50, || 100));
    budget.release(60);
    assert!(!budget.claim(60, || 40));
    assert!(budget.claim(60, || 100));
}
