#[test]
fn performance_distinguishes_rare_slow_calls_and_overflow() {
    let mut timing = Timing::default();
    for _ in 0..19 {
        timing.record(Duration::from_secs(1), false);
    }
    timing.record(Duration::from_secs(70), true);
    assert_eq!(timing.count, 20);
    assert_eq!(timing.errors, 1);
    for (limit, count) in BOUNDS.iter().zip(timing.buckets) {
        assert_eq!(count, if *limit < 1000 { 0 } else { 19 });
    }
}
