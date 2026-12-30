#[test]
fn continuous_speech_is_not_cut_at_45_seconds() {
    let mut capture = Capture::default();
    for _ in 0..(50 * 46) {
        capture.push(vec![1000; FRAME]).unwrap();
    }
    assert!(capture.end.is_some_and(|end| end > Instant::now()));
    assert_eq!(
        capture.finish().unwrap().len(),
        44 + 46 * SAMPLE_RATE as usize * 2
    );
}

#[test]
fn pipeline_ignores_noise_and_starts_a_fresh_turn_after_interruption() {
    let mut capture = Capture::default();
    for _ in 0..80 {
        assert!(!capture.push(vec![10; FRAME]).unwrap());
    }
    assert!(capture.finish().is_none());
    for _ in 0..10 {
        assert!(!capture.push(vec![2000; FRAME]).unwrap());
        assert!(!capture.push(vec![0; FRAME]).unwrap());
    }
    assert!(capture.finish().is_none());
    for i in 1..=12 {
        assert_eq!(capture.push(vec![2000; FRAME]).unwrap(), i == 5);
    }
    let wav = capture.finish().unwrap();
    assert_eq!(wav.len(), 44 + 12 * FRAME * 2);
    assert_eq!(&wav[24..28], &SAMPLE_RATE.to_le_bytes());
    assert!(capture.finish().is_none());
}
