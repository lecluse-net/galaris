use serde_json::json;
use axum::{Json, Router, extract::Multipart, http::HeaderMap, routing::post};
use tokio::net::TcpListener;

use super::*;

#[tokio::test]
async fn elevenlabs_transcribes_batch_audio_with_locale_and_native_receipt() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    let router = Router::new().route(
        "/v1/speech-to-text",
        post(|headers: HeaderMap, mut parts: Multipart| async move {
            assert_eq!(headers["xi-api-key"], "synthetic-only");
            assert!(headers.get("authorization").is_none());
            let mut fields = std::collections::BTreeMap::new();
            while let Some(part) = parts.next_field().await.unwrap() {
                let name = part.name().unwrap().to_owned();
                if name == "file" {
                    assert_eq!(part.content_type(), Some("audio/wav"));
                }
                assert!(fields.insert(name, part.bytes().await.unwrap()).is_none());
            }
            assert_eq!(fields.len(), 3);
            assert_eq!(fields["model_id"].as_ref(), b"scribe_v2");
            assert_eq!(fields["language_code"].as_ref(), b"fr");
            let text = match fields["file"].as_ref() {
                b"speech" => Some(" hello "),
                b"silent" => Some(" "),
                _ => None,
            };
            (
                [("request-id", "receipt"), ("x-request-id", "legacy")],
                Json(json!({"text":text})),
            )
        }),
    );
    let service = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let driver = || {
        TranscriptionDriver::new(
            &base,
            "elevenlabs",
            Some("elevenlabs"),
            "scribe_v2_realtime",
            "synthetic-only".into(),
        )
        .unwrap()
    };
    let input = |data: &str| Dictation {
        bytes: data.as_bytes().to_vec(),
        format: AudioFormat::Wav,
        language: " FR-fr ".into(),
    };
    let result = driver().run(input("speech")).await.unwrap();
    assert_eq!(result.effective_model, "scribe_v2");
    assert_eq!(result.request_id.as_deref(), Some("receipt"));
    assert_eq!(result.text, "hello");
    assert!(driver().run(input("silent")).await.is_err());
    let silent = driver().run_segment(input("silent")).await.unwrap();
    assert!(silent.text.is_empty());
    assert_eq!(silent.request_id.as_deref(), Some("receipt"));
    assert!(driver().run_segment(input("malformed")).await.is_err());
    service.abort();
}

#[test]
fn huggingface_transcription_ignores_the_saved_chat_origin() {
    let driver = TranscriptionDriver::new(
        "https://proxy.invalid:9443/custom/v1",
        "openai_compatible",
        Some("huggingface"),
        "org/fixture",
        "synthetic-only".into(),
    )
    .unwrap();
    let registered = adapters::by_code(Some("huggingface")).transcription.unwrap();
    assert_eq!(driver.protocol.type_id(), registered.type_id());
    assert_eq!(driver.endpoint.as_str(), "https://router.huggingface.co/v1");
}

#[tokio::test]
async fn groq_compatible_transcription_sends_multipart_and_reads_the_receipt() {
    const MODEL: &str = "whisper-large-v3-turbo";
    const AUDIO: &[u8] = b"synthetic audio";
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/openai/v1", listener.local_addr().unwrap());
    let app = Router::new().route(
        "/openai/v1/audio/transcriptions",
        post(|headers: HeaderMap, mut parts: Multipart| async move {
            assert_eq!(headers["authorization"], "Bearer synthetic-groq-key");
            let mut fields = std::collections::BTreeMap::new();
            while let Some(part) = parts.next_field().await.unwrap() {
                let name = part.name().unwrap().to_owned();
                if name == "file" {
                    assert_eq!(part.file_name(), Some("dictation.wav"));
                    assert_eq!(part.content_type(), Some("audio/wav"));
                }
                assert!(fields.insert(name, part.bytes().await.unwrap()).is_none());
            }
            assert_eq!(fields.len(), 3);
            assert_eq!(fields["model"].as_ref(), MODEL.as_bytes());
            assert_eq!(fields["language"].as_ref(), b"fr");
            assert_eq!(fields["file"].as_ref(), AUDIO);
            (
                [("x-request-id", "synthetic-groq-transcription")],
                Json(json!({"text": " Transcription synthétique. "})),
            )
        }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let result = TranscriptionDriver::new(
        &base,
        "openai_compatible",
        Some("groq"),
        MODEL,
        "synthetic-groq-key".into(),
    )
    .unwrap()
    .run(Dictation {
        bytes: AUDIO.to_vec(),
        format: AudioFormat::Wav,
        language: "fr".into(),
    })
    .await;
    server.abort();
    let result = result.unwrap();
    assert_eq!(result.effective_model, MODEL);
    assert_eq!(result.text, "Transcription synthétique.");
    assert_eq!(
        result.request_id.as_deref(),
        Some("synthetic-groq-transcription")
    );
    assert_eq!(result.usage.token_quality, UsageQuality::Unknown);
}
