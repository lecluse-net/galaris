#[test]
fn join_restores_fifo_arrivals_and_consumes_each_once() {
    let scope = Uuid::new_v4();
    let inputs = vec!["fast".to_owned(), "slow".to_owned()];
    let mut cursor = Cursor::default();
    cursor.counts.insert("fast".into(), 2);
    assert!(cursor.group(scope, &inputs, 1).is_none());
    let mut resumed: Cursor = serde_json::from_value(json!(cursor)).unwrap();
    // An earlier snapshot could hold an unconsumed id. Drain it first.
    let old = Uuid::new_v4();
    resumed.queues.insert("fast".into(), VecDeque::from([old]));
    resumed.counts.insert("slow".into(), 1);
    assert_eq!(
        resumed.group(scope, &inputs, 1),
        Some(vec![old, occurrence(scope, "slow", 1)])
    );
    assert!(!resumed.balanced(&inputs));
    resumed.counts.insert("slow".into(), 2);
    assert_eq!(
        resumed.group(scope, &inputs, 2),
        Some(vec![
            occurrence(scope, "fast", 2),
            occurrence(scope, "slow", 2)
        ])
    );
    assert!(resumed.balanced(&inputs));
    assert!(resumed.queues.values().all(VecDeque::is_empty));
}
