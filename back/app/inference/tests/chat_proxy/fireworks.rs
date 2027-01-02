use crate::app::inference::rig::{ModelDriver, Media};
use base64::{Engine, engine::general_purpose::STANDARD};

use super::*;
use crate::app::{
    inference::contracts::{DriverEvent, InferenceDriver},
    inference::{model_admission::prepare_direct_model, rig::RigMedia},
};

const MODEL: &str = "accounts/fireworks/models/synthetic-catalog-vision";
const PNG: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR42mNgYNcCAAA8ADL1WO7iAAAAAElFTkSuQmCC";

async fn vision_upstream(
    State(received): State<Arc<Mutex<Vec<Value>>>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> impl IntoResponse {
    assert_eq!(
        headers.get(header::AUTHORIZATION).unwrap(),
        "Bearer synthetic-chat-provider-key"
    );
    received.lock().unwrap().push(body);
    let response = json!({
        "id":"resp_fireworks_synthetic", "object":"response", "model":MODEL,
        "created_at":1,"status":"completed",
        "output":[{"type":"message","id":"msg_synthetic","role":"assistant","status":"completed",
            "content":[{"type":"output_text","text":"Image synthétique reçue.","annotations":[]}]}],
        "usage":{"input_tokens":23,"output_tokens":7,"total_tokens":30},
    });
    let output = [
        json!({"type":"response.output_text.delta","item_id":"msg_synthetic","output_index":0,
            "content_index":0,"delta":"Image synthétique reçue."}),
        json!({"type":"response.output_item.done","output_index":0,"item":response["output"][0]}),
        json!({"type":"response.completed","response":response}),
    ];
    Sse::new(futures_util::stream::iter(output.into_iter().map(
        |value| Ok::<_, std::convert::Infallible>(Event::default().data(value.to_string())),
    )))
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL rust_test and local HTTP"]
async fn postgres_fireworks_admits_chat_controls_and_only_catalogue_approved_vision() {
    use futures_util::StreamExt as _;

    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test"
    );
    let (owner, caller) = token(&pool, "fireworks-proxy-owner", false).await;
    let (_, outsider) = token(&pool, "fireworks-proxy-outsider", false).await;
    let provider = Provider {
        sent: Arc::new(Mutex::new(Vec::new())),
        finish_live: Arc::new(Semaphore::new(0)),
    };
    let sent_images = Arc::new(Mutex::new(Vec::new()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!(
        "http://{}/fireworks/custom/V1",
        listener.local_addr().unwrap()
    );
    let mock = Router::new()
        .route("/fireworks/custom/V1/chat/completions", post(upstream))
        .with_state(provider.clone())
        .merge(
            Router::new()
                .route("/fireworks/custom/V1/responses", post(vision_upstream))
                .with_state(sent_images.clone()),
        );
    let upstream_server = tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });
    let code = format!("fireworks-fixture-{}", Uuid::new_v4().simple());
    let provider_id: i32 = sqlx::query_scalar(
        "INSERT INTO public.llm_providers(name,catalog_code,base_url,api_key,user_id)
         VALUES($1,'fireworks',$2,'synthetic-chat-provider-key',$3) RETURNING id",
    )
    .bind(&code)
    .bind(base_url)
    .bind(owner)
    .fetch_one(&pool)
    .await
    .unwrap();
    let model_id: i32 = sqlx::query_scalar(
        "INSERT INTO public.llms(llm_provider_id,code,llm_name,label,service_capabilities,input_image)
         VALUES($1,$2,$3,$2,'[\"chat\"]',false) RETURNING id",
    )
    .bind(provider_id)
    .bind(&code)
    .bind(MODEL)
    .fetch_one(&pool)
    .await
    .unwrap();
    let shutdown = CancellationToken::new();
    let state = AppState {
        pool: pool.clone(),
        encryption: None,
        secure_cookies: false,
        shutdown: shutdown.clone(),
    };
    let worker = tokio::spawn(worker::serve(pool.clone(), None, shutdown.clone()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!(
        "http://{}/api/llm/openai/chat/completions",
        listener.local_addr().unwrap()
    );
    let server = tokio::spawn(async move {
        axum::serve(listener, routes().with_state(state))
            .await
            .unwrap()
    });
    let client = crate::app::llm::provider_resources::client().unwrap();
    let proxy_request = |stream: bool, effort: Value| {
        json!({
            "model":code, "messages":[{"role":"user","content":"Fireworks fixture"}],
            "stream":stream, "max_tokens":40, "max_completion_tokens":20, "stop":["End"],
            "temperature":0.3,"top_p":0.7,"prediction":{"type":"content","content":"synthetic prediction"},
            "metadata":{"fixture":"synthetic"},"seed":17,"user":"synthetic-owner","reasoning_effort":effort,
        })
    };
    let request = |token, body| client.post(&endpoint).bearer_auth(token).json(&body).send();
    let result = std::panic::AssertUnwindSafe(async {
        for (bearer, effort, status) in [
            (&outsider, json!("high"), StatusCode::NOT_FOUND),
            (
                &caller,
                json!({"invalid":true}),
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
        ] {
            assert_eq!(
                request(bearer, proxy_request(false, effort))
                    .await
                    .unwrap()
                    .status(),
                status
            );
        }
        assert!(provider.sent.lock().unwrap().is_empty());
        for (stream, effort, expected) in [(false, "xhigh", "max"), (true, "none", "none")] {
            let response = request(&caller, proxy_request(stream, json!(effort)))
                .await
                .unwrap();
            let status = response.status();
            let id = Uuid::parse_str(
                response.headers()["x-galaris-llm-call-id"]
                    .to_str()
                    .unwrap(),
            )
            .unwrap();
            let body = response.text().await.unwrap();
            assert_eq!(status, StatusCode::OK, "{body}");
            if stream {
                assert!(body.contains("Bonjour ") && body.contains("à tous"));
                assert_eq!(body.matches("data: [DONE]").count(), 1);
            } else {
                let completion: Value = serde_json::from_str(&body).unwrap();
                assert_eq!(
                    completion["choices"][0]["message"]["content"],
                    "Bonjour à tous"
                );
                assert_eq!(completion["usage"]["total_tokens"], 17);
            }
            let sent = provider.sent.lock().unwrap().last().unwrap().clone();
            assert_eq!(sent["model"], MODEL);
            assert_eq!(sent["prediction"]["content"], "synthetic prediction");
            assert_eq!(sent["metadata"], json!({"fixture":"synthetic"}));
            assert_eq!(sent["reasoning_effort"], expected);
            assert_eq!(sent["top_p"], 0.7);
            assert_eq!(sent["seed"], 17);
            assert_eq!(sent["max_tokens"], 20);
            assert_eq!(sent["user"], "synthetic-owner");
            let stored: (i32, i32, String, i32, i32, bool) = sqlx::query_as(
                "SELECT llm_id,requester_user_id,status,input_tokens,output_tokens,
                    NOT EXISTS(SELECT 1 FROM llm_provider_permits WHERE call_id=c.id)
                 FROM public.llm_calls c WHERE id=$1",
            )
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap();
            assert_eq!(stored, (model_id, owner, "completed".into(), 12, 5, true));
        }
        assert_eq!(provider.sent.lock().unwrap().len(), 2);

        for allowed in [false, true, false] {
            sqlx::query("UPDATE public.llms SET input_image=$2 WHERE id=$1")
                .bind(model_id)
                .bind(allowed)
                .execute(&pool)
                .await
                .unwrap();
            let model = prepare_direct_model(&pool, None, model_id, owner, false)
                .await
                .unwrap();
            assert_eq!(model.driver.supports_image_input(), allowed);
            let id = Uuid::new_v4();
            let image = RigMedia::new("image/png", STANDARD.decode(PNG).unwrap()).unwrap();
            let call = model.driver.physical_image_call_for(id, image);
            let inference = serde_json::from_value::<ChatInput>(proxy_request(false, json!("low")))
                .unwrap()
                .into_inference(
                    id,
                    model_id,
                    TierEffort::Concrete(None),
                    RawReasoningPolicy::Strict,
                    10.0,
                    &HeaderMap::new(),
                )
                .unwrap();
            let events = call.stream(inference).collect::<Vec<_>>().await;
            if allowed {
                let Some(Ok(DriverEvent::Completed(result))) = events.last() else {
                    panic!("no native Fireworks image completion");
                };
                assert_eq!(result.text, "Image synthétique reçue.");
                assert_eq!(result.usage.input_tokens, 23);
            } else {
                assert!(matches!(
                    events.as_slice(),
                    [Err(InferenceError::InvalidRequest(_))]
                ));
            }
        }
        let sent = sent_images.lock().unwrap();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0]["model"], MODEL);
        assert_eq!(sent[0]["store"], false);
        assert!(sent[0].get("prediction").is_none());
        let image = sent[0]["input"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|message| message["content"].as_array().unwrap())
            .find(|part| part["type"] == "input_image")
            .unwrap();
        assert_eq!(image["image_url"], format!("data:image/png;base64,{PNG}"));
    });
    let result = futures_util::FutureExt::catch_unwind(result).await;
    shutdown.cancel();
    worker.await.unwrap();
    server.abort();
    upstream_server.abort();
    sqlx::query("UPDATE public.llm_providers SET deleted_at=clock_timestamp() WHERE id=$1")
        .bind(provider_id)
        .execute(&pool)
        .await
        .unwrap();
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
}
