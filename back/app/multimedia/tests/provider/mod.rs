use super::*;
use axum::{
    Json, Router,
    extract::Query,
    http::HeaderMap,
    routing::{get, post},
};
use contracts::{Observation, Request};
use serde_json::json;

#[tokio::test]
async fn sunoapi_distinguishes_rejected_admission_from_transient_polling_errors() {
    let callback = "https://example.invalid/callback";
    let routes = Router::new()
        .route("/generate/sounds", post(move |headers:HeaderMap, Json(body):Json<Value>| async move {
            assert_eq!(headers["authorization"],"Bearer synthetic");
            assert_eq!(body,json!({"model":"V5","callBackUrl":callback,"prompt":"Rain","soundLoop":true}));
            Json(json!({"code":429}))
        }))
        .route("/generate", post(move |Json(body):Json<Value>| async move {
            assert_eq!(body,json!({"model":"V5_5","callBackUrl":callback,"prompt":"Words","title":"Rain","style":"Jazz","duration":360,"instrumental":false,"customMode":true}));
            Json(json!({"code":200,"data":{"taskId":"song/1"}}))
        }))
        .route("/generate/record-info",get(|Query(query):Query<std::collections::HashMap<String,String>>| async move {
            Json(match query["taskId"].as_str(){
                "song/1"=>json!({"code":429}),
                "callback"=>json!({"code":200,"data":{"status":"CALLBACK_EXCEPTION"}}),
                "failed"=>json!({"code":200,"data":{"status":"GENERATE_AUDIO_FAILED"}}),
                "tracks"=>json!({"code":200,"data":{"status":"SUCCESS","response":{"sunoData":[
                    {"id":"first","audioUrl":"https://example.invalid/first.mp3"},
                    {"audio_url":"https://example.invalid/second.mp3"}
                ]}}}),
                _=>panic!("unexpected poll"),
            })
        }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let transport = Transport::new(
        &format!("http://{}", listener.local_addr().unwrap()),
        "synthetic".into(),
    )
    .unwrap();
    let service = tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() });
    let provider = Provider::SunoApi;
    let sound: Request = serde_json::from_value(
        json!({"operation":"sound_generate","model":"sound:V5","prompt":"Rain","loop":true}),
    )
    .unwrap();
    assert!(matches!(
        provider
            .submit(&transport, &sound, "http://example.invalid")
            .await,
        Err(ExchangeError::InvalidRequest)
    ));
    assert!(matches!(
        provider.submit(&transport, &sound, callback).await,
        Err(ExchangeError::Rejected)
    ));
    let mut song:Request=serde_json::from_value(json!({"operation":"music_generate","model":"V5_5","prompt":"Song","title":"Rain","style":"Jazz","lyrics":"Words","duration":361})).unwrap();
    assert!(matches!(
        provider.submit(&transport, &song, callback).await,
        Err(ExchangeError::InvalidRequest)
    ));
    song.duration = Some(360);
    let Ok(Observation::Running { external_id }) =
        provider.submit(&transport, &song, callback).await
    else {
        panic!("missing admission")
    };
    assert!(matches!(
        provider.poll(&transport, &song, &external_id).await,
        Err(ExchangeError::Unavailable)
    ));
    assert!(matches!(
        provider.poll(&transport, &song, "callback").await,
        Ok(Observation::Unknown)
    ));
    assert!(matches!(
        provider.poll(&transport, &song, "failed").await,
        Ok(Observation::Failed)
    ));
    let Ok(Observation::Complete { artifacts, .. }) =
        provider.poll(&transport, &song, "tracks").await
    else {
        panic!("missing tracks")
    };
    assert_eq!(artifacts.len(), 2);
    assert_eq!(artifacts[0].external_id, "first");
    assert_eq!(artifacts[1].external_id, "1");
    assert!(supported_model("sound_generate", "sunoapi", "sound:V6"));
    assert!(supported_model("music_generate", "sunoapi", "V6_1_WILD"));
    assert!(supported_model(
        "audio_listen",
        "openai_compatible",
        "synthetic"
    ));
    assert_eq!(identifier(&json!(".".repeat(300))).unwrap().len(), 300);
    service.abort();
}

#[tokio::test]
async fn sunoapi_reuses_the_authenticated_task_id_without_resubmitting() {
    let routes = Router::new()
        .route("/generate", post(|headers: HeaderMap, Json(body): Json<Value>| async move {
            assert_eq!(headers["authorization"],"Bearer synthetic");
            assert_eq!(body["callBackUrl"],"https://public.example.invalid/callback/token");
            Json(json!({"code":200,"data":{"taskId":"suno task"}}))
        }))
        .route("/generate/record-info", get(|Query(query): Query<std::collections::HashMap<String,String>>, headers: HeaderMap| async move {
            assert_eq!(headers["authorization"],"Bearer synthetic");
            assert_eq!(query["taskId"],"suno task");
            Json(json!({"code":200,"data":{"status":"SUCCESS","response":{"sunoData":[
                {"id":"track-id","audioUrl":"https://media.example.invalid/track.mp3"}
            ]}}}))
        }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let provider = tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() });
    let callback = "https://public.example.invalid/callback/token";
    let input: Request = serde_json::from_value(json!({
        "operation":"music_generate","model":"V5","prompt":"Synthetic music"
    })).unwrap();
    let vendor = Provider::from_code("sunoapi").unwrap();
    let transport = Transport::new(&base, "synthetic".into()).unwrap();
    let result = vendor.submit(&transport, &input, callback).await.unwrap();
    let Observation::Running { external_id } = result else {
        panic!("expected a task id")
    };
    assert_eq!(external_id, "suno task");
    let Observation::Complete { external_id, artifacts, .. } =
        vendor.poll(&transport, &input, &external_id).await.unwrap()
    else {
        panic!("expected a completed task")
    };
    assert_eq!(external_id.as_deref(), Some("suno task"));
    assert_eq!(artifacts[0].external_id, "track-id");
    provider.abort();
}
