#[test]
fn late_receipts_preserve_delivery_and_terminal_states() {
    assert!(advance("sent", "failed"));
    assert!(advance("delivered", "read"));
    assert!(!advance("read", "delivered"));
    assert!(!advance("failed", "sent"));
    assert!(!advance("delivered", "failed"));
    assert!(!advance("sent", "unknown"));
}
