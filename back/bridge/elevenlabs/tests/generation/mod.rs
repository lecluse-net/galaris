use super::*;
use crate::app::multimedia::provider::Provider;
use axum::{Json, Router, extract::OriginalUri, http::HeaderMap, routing::post};

#[tokio::test]
async fn elevenlabs_music_and_sounds_preserve_lyrics_duration_and_loop_contracts() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    let (sent, mut requests) = tokio::sync::mpsc::unbounded_channel();
    let handler = move |headers: HeaderMap,
                        OriginalUri(uri): OriginalUri,
                        Json(body): Json<Value>| async move {
        assert_eq!(headers["xi-api-key"], "synthetic-only");
        assert!(headers.get("authorization").is_none());
        sent.send((uri.path().to_string(), body)).unwrap();
        "ID3synthetic"
    };
    let router = Router::new()
        .route("/v1/sound-generation", post(handler.clone()))
        .route("/v1/music", post(handler));
    let service = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let transport = Transport::new(&base, "synthetic-only".into()).unwrap();
    let provider = Provider::from_code("elevenlabs").unwrap();
    let mut sound: Request=serde_json::from_value(json!({"operation":"sound_generate","model":"eleven_text_to_sound_v2","prompt":"Wind","duration":30,"loop":true})).unwrap();
    let result = provider.submit(&transport, &sound, "").await.unwrap();
    assert!(
        matches!(result,Observation::Complete{artifacts,..} if matches!(&artifacts[0].source,ArtifactSource::Content(bytes) if bytes==b"ID3synthetic"))
    );
    assert_eq!(
        requests.try_recv().unwrap(),
        (
            "/v1/sound-generation".to_string(),
            json!({"model_id":"eleven_text_to_sound_v2","text":"Wind","duration_seconds":30,"loop":true})
        )
    );
    sound.duration = Some(31);
    assert!(matches!(
        provider.submit(&transport, &sound, "").await,
        Err(ExchangeError::InvalidRequest)
    ));
    for model in ["music_v1", "music_v2", "music_v2_5"] {
        let mut input:Request=serde_json::from_value(json!({"operation":"music_generate","model":model,"prompt":"Theme","composition":{"styles":["jazz"],"sections":[{"name":"Verse","duration_ms":3000,"lyrics":["Hello"],"styles":["calm"]}]}})).unwrap();
        provider.submit(&transport, &input, "").await.unwrap();
        let (path, body) = requests.try_recv().unwrap();
        assert_eq!(path, "/v1/music");
        assert_eq!(body["model_id"], model);
        let plan = &body["composition_plan"];
        if model == "music_v1" {
            assert_eq!(plan["positive_global_styles"], json!(["Theme", "jazz"]));
            assert_eq!(plan["sections"][0]["lines"], json!(["Hello"]));
        } else {
            assert_eq!(
                plan["chunks"][0]["positive_styles"],
                json!(["Theme", "jazz", "calm"])
            );
            assert_eq!(plan["chunks"][0]["text"], "[Verse]\nHello");
        }
        input.duration = Some(12);
        assert!(matches!(
            provider.submit(&transport, &input, "").await,
            Err(ExchangeError::InvalidRequest)
        ));
        input.composition = None;
        input.instrumental = true;
        provider.submit(&transport, &input, "").await.unwrap();
        assert_eq!(
            requests.try_recv().unwrap().1,
            json!({"model_id":model,"prompt":"Theme","force_instrumental":true,"music_length_ms":12000})
        );
    }
    assert!(requests.try_recv().is_err());
    service.abort();
}
