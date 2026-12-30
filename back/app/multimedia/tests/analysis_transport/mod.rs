use super::*;
use axum::{Json, Router, http::HeaderMap, routing::post};
#[tokio::test]
async fn media_analysis_sends_bytes_not_resource_addresses_and_preserves_provider_cost() {
    let app=Router::new().route("/v1/chat/completions",post(|headers:HeaderMap,Json(body):Json<Value>|async move{
        assert_eq!(headers["authorization"],"Bearer synthetic-api");
        assert_eq!(body["model"],"synthetic-test-model");
        let parts=body["messages"][0]["content"].as_array().unwrap();
        assert_eq!(parts[0],json!({"type":"text","text":"Describe this fixture"}));
        match parts[1]["type"].as_str() {
            Some("input_audio")=>assert_eq!(parts[1]["input_audio"],json!({"data":"AQID","format":"wav"})),
            Some("image_url")=>assert_eq!(parts[1]["image_url"]["url"],"data:image/png;base64,AQID"),
            Some("video_url")=>assert_eq!(parts[1]["video_url"]["url"],"data:video/mp4;base64,AQID"),
            _=>panic!("unrecognized content part"),
        }
        Json(json!({"choices":[{"message":{"content":"Synthetic finding"}}],"usage":{"cost":0.001}}))
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let provider = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let input = |op| {
        serde_json::from_value::<Request>(json!({"operation":op,"model":"synthetic-test-model",
        "prompt":"Describe this fixture"}))
        .unwrap()
    };
    let other = Driver::for_provider("mammouth").unwrap();
    let audio = other.transport(&base, "synthetic-api".into()).unwrap();
    assert_eq!(
        other
            .analyze(&audio, &input("audio_read"), "text/plain", &[1, 2, 3])
            .await
            .err(),
        Some(ExchangeError::InvalidRequest)
    );
    let result = other
        .analyze(&audio, &input("audio_read"), "audio/wav", &[1, 2, 3])
        .await
        .unwrap();
    assert_eq!(result.text, "Synthetic finding");
    assert_eq!(result.cost, None);
    let router = Driver::for_provider("openrouter").unwrap();
    let video = router
        .transport(&format!("{base}/v1"), "synthetic-api".into())
        .unwrap();
    assert_eq!(
        router
            .analyze(&video, &input("video_read"), "video/mp4", &[1, 2, 3])
            .await
            .unwrap()
            .cost,
        Some(0.001)
    );
    let image = router
        .analyze(&video, &input("image_read"), "image/png", &[1, 2, 3])
        .await
        .unwrap();
    assert_eq!(image.text, "Synthetic finding");
    assert_eq!(image.cost, Some(0.001));
    provider.abort();
}

#[tokio::test]
async fn compatible_vision_sends_full_instructions_and_omits_absent_key() {
    let app = Router::new().route(
        "/v1/chat/completions",
        post(|headers: HeaderMap, Json(body): Json<Value>| async move {
            assert!(!headers.contains_key("authorization"));
            let parts = &body["messages"][0]["content"];
            assert_eq!(parts[0]["text"], "x".repeat(10_001));
            assert_eq!(parts[1]["image_url"]["url"], "data:image/gif;base64,AQID");
            Json(json!({"choices":[{"message":{"content":"Synthetic finding"}}]}))
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    let provider = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let input = serde_json::from_value::<Request>(json!({"operation":"image_read",
        "model":"synthetic","prompt":"x".repeat(10_001)}))
    .unwrap();
    let driver = Driver::for_provider("openai_compatible").unwrap();
    let client = driver.transport(&base, String::new()).unwrap();
    let result = driver
        .analyze(&client, &input, "image/gif", &[1, 2, 3])
        .await
        .unwrap();
    assert_eq!(result.text, "Synthetic finding");
    provider.abort();
}
