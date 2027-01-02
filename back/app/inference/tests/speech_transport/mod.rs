use serde_json::json;
use crate::bridge;
use super::*;
use axum::{Json, Router, extract::OriginalUri, http::HeaderMap, routing::post};

#[test]
fn huggingface_speech_uses_only_the_pinned_audio_origin() {
    let driver = |kind| {
        SpeechDriver::new(
            "https://proxy.invalid:9443/custom/v1",
            "openai_compatible",
            Some("huggingface"),
            "org/fixture",
            kind,
            &json!({}),
            "synthetic-only".into(),
        )
    };
    assert!(driver("voice").is_err());
    let audio = driver("model").unwrap();
    let registered = adapters::by_code(Some("huggingface")).speech.unwrap();
    assert_eq!(audio.wire.type_id(), registered.type_id());
    assert_eq!(audio.endpoint.as_str(), "https://router.huggingface.co/v1");
}

#[tokio::test]
async fn elevenlabs_speech_uses_the_configured_voice_and_returns_only_mp3() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    let router=Router::new().route("/v1/text-to-speech/test",post(|headers:HeaderMap,OriginalUri(uri):OriginalUri,Json(body):Json<Value>|async move{
        assert_eq!(headers["xi-api-key"],"synthetic-only");
        assert_eq!(headers["accept"],"audio/mpeg");
        assert_eq!(uri.query(),Some("output_format=mp3_44100_128"));
        assert_eq!(body["model_id"],"eleven_multilingual_v2");
        assert_eq!(body["voice_settings"],json!({"speed":1.0}));
        match body["text"].as_str() {
            Some("hello") => {
                assert!(body.get("language_code").is_none());
                "ID3fixture"
            }
            Some("bonjour") => {
                assert_eq!(body["language_code"],"fr-CA");
                "ID3bonjour"
            }
            _ => "",
        }
    }));
    let service = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let driver = || {
        SpeechDriver::new(
            &base,
            "elevenlabs",
            Some("elevenlabs"),
            "voice:test",
            "voice",
            &json!({}),
            "synthetic-only".into(),
        )
        .unwrap()
    };
    let result = driver().run("hello".into()).await.unwrap();
    assert_eq!(result.bytes, b"ID3fixture");
    let localized = driver()
        .run_localized("bonjour".into(), " fr-CA ".into())
        .await
        .unwrap();
    assert_eq!(localized.bytes, b"ID3bonjour");
    assert!(driver().run("empty".into()).await.is_err());
    let mut endpoint = Url::parse(&base).unwrap();
    let options = bridge::elevenlabs::speech::Options {
        voice: "voice:alternate",
        language: "fr-FR",
        speed: Some(1.1),
        stability: Some(0.7),
        similarity_boost: Some(0.8),
        style: Some(0.2),
        use_speaker_boost: Some(true),
        ..Default::default()
    };
    let (_, body) = options.synthesis(&mut endpoint, "test", "Hello").unwrap();
    assert_eq!(endpoint.path(), "/v1/text-to-speech/alternate");
    assert_eq!(
        body,
        json!({"text":"Hello","model_id":"eleven_multilingual_v2","language_code":"fr-FR","voice_settings":{"speed":1.1,"stability":0.7,"similarity_boost":0.8,"style":0.2,"use_speaker_boost":true}})
    );
    service.abort();
}
