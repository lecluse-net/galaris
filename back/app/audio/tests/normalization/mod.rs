use std::{path::Path, process::Command};

use serde_json::Value;
use uuid::Uuid;

use super::*;

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let parent =
            std::env::var_os("TMPDIR").map_or_else(|| PathBuf::from("target"), PathBuf::from);
        let path = parent.join(format!("audio-normalization-{}", Uuid::new_v4()));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn synthetic_video(path: &Path) {
    let result = Command::new("/usr/bin/ffmpeg")
        .args([
            "-hide_banner",
            "-nostdin",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=c=black:s=16x16:r=10",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=600:sample_rate=16000",
            "-f",
            "lavfi",
            "-i",
            "anullsrc=r=16000:cl=mono",
            "-t",
            "3",
            "-map",
            "0:v",
            "-map",
            "1:a",
            "-map",
            "2:a",
            "-c:v",
            "mpeg4",
            "-c:a",
            "aac",
        ])
        .arg(path)
        .output()
        .expect("ffmpeg is required in the backend test image");
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}

#[tokio::test]
async fn real_mp4_uses_first_track_and_transcribes_only_the_requested_prefix() {
    let scratch = Scratch::new();
    let source = scratch.0.join("recording.mp4");
    let destination = scratch.0.join("normalized");
    synthetic_video(&source);
    let original = fs::read(&source).unwrap();
    let cancellation = CancellationToken::new();
    let duration = media_audio_duration(&source, &cancellation)
        .await
        .unwrap()
        .unwrap();
    assert!((duration - 3.0).abs() < 0.1);

    let chunks = normalize_for_transcription(
        &source,
        &destination,
        NormalizationOptions {
            chunk_seconds: 1,
            max_duration_seconds: Some(1.25),
        },
        &cancellation,
    )
    .await
    .unwrap();

    assert_eq!(
        chunks
            .iter()
            .map(|chunk| (chunk.index, chunk.start_seconds, chunk.end_seconds))
            .collect::<Vec<_>>(),
        [(1, 0.0, 1.0), (2, 1.0, 1.25)],
    );
    assert_eq!(fs::read(&source).unwrap(), original);

    let mut total_samples = 0;
    for chunk in chunks {
        let probe = Command::new("/usr/bin/ffprobe")
            .args([
                "-v",
                "error",
                "-show_entries",
                "stream=codec_name,channels,sample_rate,bit_rate",
                "-of",
                "json",
            ])
            .arg(&chunk.path)
            .output()
            .unwrap();
        assert!(probe.status.success());
        let metadata: Value = serde_json::from_slice(&probe.stdout).unwrap();
        let streams = metadata["streams"].as_array().unwrap();
        assert_eq!(streams.len(), 1);
        assert_eq!(streams[0]["codec_name"], "mp3");
        assert_eq!(streams[0]["channels"], 1);
        assert_eq!(streams[0]["sample_rate"], "32000");
        assert_eq!(streams[0]["bit_rate"], "96000");

        let decoded = Command::new("/usr/bin/ffmpeg")
            .args(["-v", "error", "-i"])
            .arg(&chunk.path)
            .args(["-f", "s16le", "pipe:1"])
            .output()
            .unwrap();
        assert!(decoded.status.success());
        assert!(
            decoded
                .stdout
                .chunks_exact(2)
                .any(|bytes| i16::from_le_bytes([bytes[0], bytes[1]]).unsigned_abs() > 100)
        );
        total_samples += decoded.stdout.len() / 2;
    }
    assert_eq!(total_samples, 40_000);
}

#[tokio::test]
async fn segment_failure_removes_previous_chunks_without_overwriting_other_files() {
    let scratch = Scratch::new();
    let source = scratch.0.join("recording.mp4");
    synthetic_video(&source);
    let destination = scratch.0.join("normalized");
    fs::create_dir(&destination).unwrap();
    let existing = destination.join("chunk-0002.mp3");
    fs::write(&existing, b"prior file").unwrap();

    let result = normalize_for_transcription(
        &source,
        &destination,
        NormalizationOptions {
            chunk_seconds: 1,
            max_duration_seconds: None,
        },
        &CancellationToken::new(),
    )
    .await;

    assert!(
        matches!(result, Err(NormalizationError::Io(error)) if error.kind() == io::ErrorKind::AlreadyExists)
    );
    assert!(!destination.join("chunk-0001.mp3").exists());
    assert_eq!(fs::read(existing).unwrap(), b"prior file");
}

#[tokio::test]
async fn invalid_duration_and_cancelled_requests_never_touch_the_filesystem() {
    let scratch = Scratch::new();
    let source = scratch.0.join("not-present");
    let destination = scratch.0.join("untouched");
    let cancellation = CancellationToken::new();
    for seconds in [0.0, -1.0, f64::NAN, f64::INFINITY] {
        let result = normalize_for_transcription(
            &source,
            &destination,
            NormalizationOptions {
                max_duration_seconds: Some(seconds),
                ..NormalizationOptions::default()
            },
            &cancellation,
        )
        .await;
        assert!(matches!(result, Err(NormalizationError::InvalidOptions)));
    }
    cancellation.cancel();
    let result = normalize_for_transcription(
        &source,
        &destination,
        NormalizationOptions::default(),
        &cancellation,
    )
    .await;
    assert!(matches!(result, Err(NormalizationError::Cancelled)));
    assert!(!destination.exists());
}

#[tokio::test]
async fn transcription_sends_only_normalized_segments_and_cleans_up_on_provider_failure() {
    use super::super::transcription::{TranscriptionError, transcribe_materialized};

    let scratch = Scratch::new();
    let source = scratch.0.join("recording.mp4");
    synthetic_video(&source);
    let options = NormalizationOptions {
        chunk_seconds: 1,
        max_duration_seconds: Some(1.25),
    };
    for fail_second in [true, false] {
        let mut calls = Vec::new();
        let result = transcribe_materialized(
            &source,
            &scratch.0,
            options,
            "fr",
            &CancellationToken::new(),
            |input| {
                assert_eq!(input.mime_type, "audio/mpeg");
                assert_eq!(input.language, "fr");
                assert!(input.bytes.starts_with(b"ID3"));
                calls.push(input.index);
                std::future::ready(if fail_second && input.index == 2 {
                    Err("provider rejected the second segment")
                } else {
                    Ok(format!("Segment {}", input.index))
                })
            },
        )
        .await;
        assert_eq!(calls, [1, 2]);
        if fail_second {
            assert!(matches!(result, Err(TranscriptionError::Provider(_))));
        } else {
            let segments = result.unwrap();
            assert_eq!(segments[0].transcript, "Segment 1");
            assert_eq!(segments[1].start_seconds, 1.0);
            assert_eq!(segments[1].end_seconds, 1.25);
        }
        assert_eq!(fs::read_dir(&scratch.0).unwrap().count(), 1);
        assert!(source.is_file());
    }
}
