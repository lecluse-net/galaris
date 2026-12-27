use super::*;
use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use tokio::net::TcpListener;
use tokio_tungstenite::{accept_async, tungstenite::Message};

#[test]
fn durable_generation_requires_a_job_and_an_eligible_specialty() {
    let job = Uuid::new_v4();
    for kind in [Specialty::SoundGenerate, Specialty::MusicGenerate] {
        assert!(Generation::new(job, 1, None, kind).is_some());
        assert!(Generation::new(job, 1, Some(Uuid::new_v4()), kind).is_some());
        assert!(Generation::new(Uuid::nil(), 1, None, kind).is_none());
        assert!(Generation::new(job, 1, Some(Uuid::nil()), kind).is_none());
    }
    assert!(Generation::new(job, 1, None, Specialty::Transcription).is_none());
}

#[tokio::test]
async fn realtime_greeting_requires_acknowledged_audio_settings() {
    for acknowledge in [false, true] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut profile = Realtime {
            model: "synthetic-voice".into(),
            voice: "voice:alloy".into(),
            base: format!("http://{}/v1", listener.local_addr().unwrap()),
            credential: String::new(),
            instructions: "Speak clearly.".into(),
            greeting: "Welcome.".into(),
            input_transcription: Some("synthetic-transcriber".into()),
        };
        assert!(!profile.available());
        profile.credential = "synthetic-only".into();
        assert!(profile.available());
        let provider = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut socket = accept_async(stream).await.unwrap();
            let event = |kind: &str| Message::Text(json!({"type":kind}).to_string().into());
            socket.send(event("session.created")).await.unwrap();
            let update = socket.next().await.unwrap().unwrap();
            let update: Value = serde_json::from_slice(&update.into_data()).unwrap();
            assert_eq!(update["type"], "session.update");
            let session = &update["session"];
            assert_eq!(session["tools"], json!([]));
            assert_eq!(session["output_modalities"], json!(["audio"]));
            assert_eq!(session["audio"]["output"]["voice"], "alloy");
            let input = &session["audio"]["input"];
            assert_eq!(input["transcription"]["model"], "synthetic-transcriber");
            assert_eq!(input["turn_detection"]["create_response"], false);
            if acknowledge {
                socket.send(event("session.updated")).await.unwrap();
                let greeting = socket.next().await.unwrap().unwrap();
                let greeting: Value = serde_json::from_slice(&greeting.into_data()).unwrap();
                assert_eq!(greeting["type"], "response.create");
                assert_eq!(greeting["response"]["instructions"], "Welcome.");
            } else {
                socket.send(event("session.created")).await.unwrap();
            }
            assert!(socket.next().await.unwrap().unwrap().is_close());
        });
        let result = tokio::time::timeout(std::time::Duration::from_secs(10), profile.connect())
            .await
            .expect("the handshake must resolve after a confirmation or a contradictory event");
        if acknowledge {
            result.unwrap().close().await.unwrap();
        } else {
            assert!(matches!(result, Err(Error::Protocol)));
        }
        provider.await.unwrap();
    }
}
