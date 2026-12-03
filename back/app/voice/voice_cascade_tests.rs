use super::*;

#[test]
fn short_noise_does_not_barge_in_and_real_onset_keeps_each_sample_once() {
    let mut capture = Segmenter::default();
    for frame in 0..28 {
        assert!(capture.input([frame; FRAME_SAMPLES], frame == 7).is_none());
    }
    for frame in 28..39 {
        assert!(capture.input([frame; FRAME_SAMPLES], true).is_none());
    }
    assert!(matches!(
        capture.input([39; FRAME_SAMPLES], true),
        Some(CaptureEvent::Started)
    ));
    for frame in 40..79 {
        assert!(capture.input([frame; FRAME_SAMPLES], false).is_none());
    }
    let Some(CaptureEvent::Completed(utterance)) = capture.input([79; FRAME_SAMPLES], false) else {
        panic!("one endpoint after 800 ms of silence");
    };
    assert_eq!(utterance.0.len(), 80 * FRAME_SAMPLES);
    for (index, frame) in utterance.0.chunks_exact(FRAME_SAMPLES).enumerate() {
        assert!(frame.iter().all(|sample| *sample == index as i16));
    }
    assert!(capture.track_stalled().is_none());
}

#[test]
fn discarded_capture_never_flushes_and_long_batch_is_not_partially_committed() {
    let mut capture = Segmenter::default();
    for _ in 0..ONSET {
        capture.input([1; FRAME_SAMPLES], true);
    }
    capture.discard();
    assert!(capture.track_stalled().is_none());
    for _ in 0..MAX_INPUT_SAMPLES / FRAME_SAMPLES {
        assert!(!matches!(
            capture.input([1; FRAME_SAMPLES], true),
            Some(CaptureEvent::Completed(_))
        ));
    }
    assert!(matches!(
        capture.input([1; FRAME_SAMPLES], true),
        Some(CaptureEvent::TooLong)
    ));
    for voiced in [true; 50].into_iter().chain([false; TRAILING]) {
        assert!(capture.input([0; FRAME_SAMPLES], voiced).is_none());
    }
    for _ in 0..ONSET - 1 {
        assert!(capture.input([1; FRAME_SAMPLES], true).is_none());
    }
    assert!(matches!(
        capture.input([1; FRAME_SAMPLES], true),
        Some(CaptureEvent::Started)
    ));
    assert!(matches!(
        capture.track_stalled(),
        Some(CaptureEvent::Completed(_))
    ));
}

#[test]
fn playback_only_advances_for_current_nonempty_final_and_cannot_reuse_it() {
    let mut gate = BargeIn::default();
    let superseded = gate.started().unwrap();
    let silence = gate.started().unwrap();
    assert_eq!(
        gate.transcribed(superseded, Some("A late response")),
        Decision::Superseded
    );
    assert_eq!(gate.transcribed(silence, Some("  ")), Decision::Resume);
    let spoken = gate.started().unwrap();
    assert_eq!(
        gate.transcribed(spoken, Some(" Next turn ")),
        Decision::Interrupt("Next turn".into())
    );
    assert_eq!(
        gate.transcribed(spoken, Some(" Next turn ")),
        Decision::Superseded
    );
    let failed = gate.started().unwrap();
    assert_eq!(gate.transcribed(failed, None), Decision::Resume);
}
