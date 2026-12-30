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
    let session = profile.connect().await.unwrap();
    provider.await.unwrap();
    let _ = session.close().await;
}
