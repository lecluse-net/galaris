use super::*;

#[test]
fn first_output_timing_counts_overlapping_calls_once_and_leaves_unknown_gaps_unmeasured() {
    let at = |second| Instant::from_timestamp(second, 0).unwrap();
    let call = |start, end: Option<i64>, output: Option<i64>| Interval {
        work_id: Uuid::nil(),
        call_id: Uuid::nil(),
        purpose: Some("agent.exec".into()),
        started_at: at(start),
        completed_at: end.map(at),
        seconds: 0.0,
        first_output_at: output.map(at),
        mail_fallback: false,
    };
    let mut calls = vec![
        call(1, Some(4), None),
        call(3, Some(5), None),
        call(7, Some(10), Some(9)),
    ];
    let measured = output_timing(&calls);
    assert_eq!(measured.first_output_seconds, Some(8.0));
    assert_eq!(measured.call_seconds_before_output, Some(6.0));
    assert_eq!(measured.between_calls_seconds, Some(2.0));
    calls[0].completed_at = None;
    let partial = output_timing(&calls);
    assert_eq!(partial.first_output_seconds, Some(8.0));
    assert_eq!(partial.call_seconds_before_output, None);
    assert_eq!(partial.between_calls_seconds, None);
}
