use super::*;

#[tokio::test]
async fn whole_recording_and_requested_prefix_cross_former_two_segment_limit() {
    // Mono PCM at 8 kHz, unsigned 8-bit. No external fixtures.
    let samples = 1_201 * 8_000u32;
    let mut wav = b"RIFF".to_vec();
    wav.extend_from_slice(&(36 + samples).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    wav.extend_from_slice(&8_000u32.to_le_bytes());
    wav.extend_from_slice(&8_000u32.to_le_bytes());
    wav.extend_from_slice(b"\x01\0\x08\0data");
    wav.extend_from_slice(&samples.to_le_bytes());
    wav.resize(44 + samples as usize, 128);
    let mut speech = Speech::new(&json!({"file":"audio"}), false).unwrap();
    let all = speech.decode(wav.clone()).await.unwrap();
    assert_eq!(all.len(), 3);
    assert!(all.iter().all(|part| !part.bytes.is_empty()));
    assert_eq!((all[2].start, all[2].end), (1_200., 1_201.));
    assert!(Speech::new(&json!({"minutes":21}), false).is_ok());
    let mut short = Speech::new(&json!({"minutes":0.5}), false).unwrap();
    let part = short.decode(wav).await.unwrap();
    assert_eq!(part.len(), 1);
    assert_eq!(part[0].end, 30.);
    assert!(Speech::new(&json!({"minutes":0}), false).is_err());
}
