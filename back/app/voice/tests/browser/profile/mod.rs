use super::*;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio_tungstenite::{
    accept_hdr_async,
    tungstenite::{
        Message,
        handshake::server::{Request, Response},
    },
};

fn selection(base: &str, key: String) -> Selection {
    Selection {
        id: 21,
        voice: "realtime:21:voice%3Aecho%2Bspring".into(),
        input_transcription: Some("synthetic-stt".into()),
        llm_name: "garden/audio".into(),
        base_url: base.into(),
        api_key: key,
        name: "Iris Garden".into(),
        job_title: "Botanist".into(),
        personality: "<p>Curious</p>".into(),
        job_description: "Teach botany".into(),
    }
}

#[test]
fn browser_voice_profile_denies_other_modes_mismatched_accounts_and_invalid_credentials() {
    let cipher =
        Encryption::from_master_key(Some("synthetic voice encryption master one"), false).unwrap();
    let other =
        Encryption::from_master_key(Some("synthetic voice encryption master two"), false).unwrap();
    let base = "https://garden.example/v1";
    assert!(native_voice(21, "tts:21").is_none());
    assert!(native_voice(21, "realtime:22:echo").is_none());
    assert_eq!(
        native_voice(21, "realtime:21:voice%3Aecho+spring").as_deref(),
        Some("voice:echo+spring")
    );
    for key in [
        other.encrypt("synthetic-token"),
        "".into(),
        "invalid\nvalue".into(),
        "gAAAA-deformed".into(),
    ] {
        assert!(selection(base, key).resolve(&cipher, "en", "Synthetic voice", "Welcome".into()).is_none());
    }
    assert!(
        selection("http://garden.example/v1", "synthetic".into())
            .resolve(&cipher, "en", "Synthetic voice", "Welcome".into())
            .is_none()
    );
    assert!(
        selection(base, "synthetic".into())
            .resolve(&cipher, "en", "Synthetic voice", "Welcome".into())
            .is_some()
    );
}

#[tokio::test]
async fn browser_voice_profile_opens_the_selected_voice_and_greets_the_caller() {
    let cipher =
        Encryption::from_master_key(Some("synthetic voice encryption master one"), false).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    let provider = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut ws = accept_hdr_async(stream, |request: &Request, response: Response| {
            assert_eq!(request.uri().path(), "/v1/realtime");
            assert_eq!(request.uri().query(), Some("model=garden%2Faudio"));
            assert_eq!(request.headers()["authorization"], "Bearer synthetic-token");
            Ok(response)
        })
        .await
        .unwrap();
        ws.send(Message::Text(
            json!({"type":"session.created"}).to_string().into(),
        ))
        .await
        .unwrap();
        let update: Value =
            serde_json::from_slice(&ws.next().await.unwrap().unwrap().into_data()).unwrap();
        let session = &update["session"];
        assert_eq!(session["audio"]["output"]["voice"], "echo+spring");
        assert_eq!(session["output_modalities"], json!(["audio"]));
        assert_eq!(session["tools"], json!([]));
        assert!(
            session["instructions"]
                .as_str()
                .unwrap()
                .contains("Iris Garden")
        );
        assert_eq!(session["audio"]["input"]["transcription"]["model"], "synthetic-stt");
        assert!(session["instructions"].as_str().unwrap().starts_with("Synthetic voice\n\nAgent:"));
        ws.send(Message::Text(
            json!({"type":"session.updated"}).to_string().into(),
        ))
        .await
        .unwrap();
        let greeting: Value =
            serde_json::from_slice(&ws.next().await.unwrap().unwrap().into_data()).unwrap();
        assert_eq!(
            greeting,
            json!({"type":"response.create","response":{"instructions":"Bonjour"}})
        );
    });
    let profile = selection(&base, cipher.encrypt("synthetic-token"))
        .resolve(&cipher, "fr-FR", "Synthetic voice", "Bonjour".into())
        .unwrap();
    let session = profile.connect::<Session>().await.unwrap();
    provider.await.unwrap();
    let _ = session.close().await;
}

mod handshake {
    use super::super::{Profile as Realtime, Session};
    use crate::app::voice::realtime::Error;
    use serde_json::json;
    use futures_util::{SinkExt, StreamExt};
    use serde_json::Value;
    use tokio::net::TcpListener;
    use tokio_tungstenite::{accept_async, tungstenite::Message};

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
            assert!(!profile.available::<Session>());
            profile.credential = "synthetic-only".into();
            assert!(profile.available::<Session>());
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
            let result = tokio::time::timeout(std::time::Duration::from_secs(10), profile.connect::<Session>())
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

}
