#[cfg(test)]
#[test]
fn optional_synthesis_keeps_transcripts_without_overriding_access_or_cancellation() {
    let mut state = Long::default();
    for error in [
        DENIED,
        InferenceError::ConnectionDenied,
        InferenceError::Cancelled,
        STORAGE,
    ] {
        assert_eq!(state.summary_failed(error), Err(error));
        assert!(!state.transcript_only);
    }
    state
        .summary_failed(InferenceError::Unavailable("Provider at capacity."))
        .unwrap();
    assert!(state.transcript_only);
    assert!(state.summary.is_none());
}
