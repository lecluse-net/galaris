use super::*;
use std::f64::consts::TAU;

fn tone(index: usize, frequency: f64) -> i16 {
    ((index as f64 * frequency * TAU / SAMPLE_RATE as f64).sin() * 12_000.0) as i16
}

#[test]
fn canonical_wav_is_signed_little_endian_and_bounded() {
    let bytes = wav(&[-1, 0, 0x1234, i16::MIN]).unwrap();
    assert_eq!(&bytes[..12], b"RIFF,\0\0\0WAVE");
    assert_eq!(
        &bytes[20..36],
        b"\x01\0\x01\0\x80\xbb\0\0\0w\x01\0\x02\0\x10\0"
    );
    assert_eq!(&bytes[36..], b"data\x08\0\0\0\xff\xff\0\0\x34\x12\0\x80");
    assert!(matches!(wav(&[]), Err(Error::InvalidInput)));
    assert!(matches!(
        wav(&vec![0; MAX_INPUT_SAMPLES + 1]),
        Err(Error::InvalidInput)
    ));
}

#[test]
fn speech_handles_midpoints_padding_and_bad_sample_boundaries() {
    let samples = [-3i16, 0, 2, i16::MAX, i16::MIN];
    let bytes = samples
        .iter()
        .flat_map(|sample| sample.to_le_bytes())
        .collect::<Vec<_>>();
    let frames = speech_frames(&bytes, 10).unwrap().collect::<Vec<_>>();
    assert_eq!(frames.len(), 1);
    assert_eq!(
        &frames[0][..10],
        &[-3, -1, 0, 1, 2, 16_384, 32_767, 0, -32_768, -32_768]
    );
    assert!(frames[0][10..].iter().all(|sample| *sample == 0));
    assert!(speech_frames(&bytes, 9).is_err());
    assert!(speech_frames(&bytes[..9], 10).is_err());
}

#[test]
fn rtp_uses_capture_clock_across_wraps_and_does_not_repeat_old_audio() {
    let mut capture = Capture::new().unwrap();
    let mut playback = Playback::new().unwrap();
    let mut frames = Vec::new();
    let frame = std::array::from_fn(|index| tone(index, 440.0));
    let timestamp = u32::MAX - FRAME_SAMPLES as u32 + 1;
    for (sequence, timestamp) in [(u16::MAX, timestamp), (0, 0), (1, 960), (2, 1_920)] {
        let packet = playback.packet(&frame).unwrap();
        assert!(
            !capture
                .packet(sequence, timestamp, packet, &mut frames)
                .unwrap()
        );
        assert!(
            !capture
                .packet(sequence, timestamp, packet, &mut frames)
                .unwrap()
        );
    }
    assert_eq!(frames.len(), 4);
    assert!(frames[3].iter().any(|sample| sample.unsigned_abs() > 5_000));
    assert!(
        capture
            .packet(4, 3_840, playback.packet(&frame).unwrap(), &mut frames)
            .unwrap()
    );
    assert_eq!(frames.len(), 5);
}

#[test]
fn variable_stereo_packets_accumulate_to_canonical_mono_without_partial_leakage() {
    let mut capture = Capture::new().unwrap();
    let mut encoder = OpusEncoder::new(SAMPLE_RATE as i32, 2, Application::Voip).unwrap();
    let mut output = [0; MAX_PACKET_BYTES];
    let mut frames = vec![];
    let count = FRAME_SAMPLES / 2;
    let stereo = (0..count)
        .flat_map(|i| [tone(i, 440.0), tone(i, 440.0)])
        .collect::<Vec<_>>();
    for (sequence, ts, new_clock) in [(8, 0, false), (10, 960, true), (11, 1440, false)] {
        let len = encoder.encode_s16(&stereo, count, &mut output).unwrap();
        assert_eq!(
            capture
                .packet(sequence, ts, &output[..len], &mut frames)
                .unwrap(),
            new_clock
        );
        assert_eq!(frames.len(), usize::from(sequence == 11));
    }
    assert!(frames[0].iter().any(|sample| sample.unsigned_abs() > 1_000));
}
