use std::time::Duration;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use axum::{
    extract::OriginalUri,
    response::{IntoResponse, Response},
};
use sqlx::PgPool;
use tokio::sync::Notify;
use uuid::Uuid;

use super::*;
use crate::app::inference::{inference_router::ownership_tests::token, transport::provider_transport};

async fn upstream(
    State((calls, entered, release)): State<(Arc<AtomicUsize>, Arc<Notify>, Arc<Notify>)>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    calls.fetch_add(1, Ordering::SeqCst);
    if body["model"] == "fixture-ollama" {
        assert!(headers.get("authorization").is_none());
        if body["input"] == json!(["missing model"]) {
            return (StatusCode::NOT_FOUND, Json(json!({"error":"private-synthetic-detail"})))
                .into_response();
        }
        if body["input"] == json!(["hold"]) {
            entered.notify_one();
            release.notified().await;
        } else {
            assert_eq!(body, json!({"model":"fixture-ollama", "input":["one"]}));
        }
        return Json(
            json!({"embedding":[1.0, -0.5], "usage":{"input_tokens":8, "total_tokens":8}}),
        )
        .into_response();
    }
    assert_eq!(headers["authorization"], "Bearer embedding-fixture-key");
    let vectors = match body["input"][0].as_str().unwrap() {
        "first" => {
            let model = match uri.path() {
                "/perplexity/v1/embeddings" => "fixture-perplexity-embed",
                "/compatibility/v1/embeddings" => "fixture-cohere-embed",
                "/fireworks/inference/v1/embeddings" => "accounts/fireworks/models/fixture-embed",
                _ => "fixture-embed",
            };
            assert_eq!(
                body,
                json!({"model":model,"input":["first","second"],"dimensions":2})
            );
            json!([{"index":1, "embedding":[0.0,1.0]}, {"index":0,"embedding":[1.0,0.0]}])
        }
        "duplicate" => {
            json!([{"index":0,"embedding":[1.0,0.0]}, {"index":0,"embedding":[0.0,1.0]}])
        }
        "wide" => json!([{"index":0, "embedding":vec![1.0; 16_001]}]),
        "one" => {
            let count = body["input"].as_array().unwrap().len();
            assert_eq!(count, 2049);
            Value::Array(
                (0..count)
                    .map(|i| json!({"index":i,"embedding":[i,1]}))
                    .collect(),
            )
        }
        "wrong width" => json!([{"embedding":[0.0]}]),
        "overflow" => json!([{"embedding":[1e100,0.0]}]),
        text => panic!("Unexpected embedding fixture input {text}"),
    };
    Json(json!({
        "data":vectors, "model":"fixture-effective", "id":"embedding-receipt",
        "usage":{"prompt_tokens":8, "total_tokens":9, "cost":0.027, "fixture_extra":true},
    }))
    .into_response()
}

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL integration database after DbAdmin"]
async fn postgres_profile_embedding_http_preserves_order_usage_and_scope() {
    crate::core::tls::install_default();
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
    let (requester, bearer) = token(&pool, "embedding", false).await;
    let (other_requester, other_bearer) = token(&pool, "embedding-other", false).await;
    let calls = Arc::new(AtomicUsize::new(0));
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    let upstream_router = Router::new()
        .route("/compatible/v1/embeddings", post(upstream))
        .route("/compatibility/v1/embeddings", post(upstream))
        .route("/fireworks/inference/v1/embeddings", post(upstream))
        .route("/perplexity/v1/embeddings", post(upstream))
        .route("/ollama/v1/embeddings", post(upstream))
        .with_state((calls.clone(), entered.clone(), release.clone()));
    let provider_server =
        tokio::spawn(async move { axum::serve(listener, upstream_router).await.unwrap() });
    let marker = Uuid::new_v4().simple().to_string();
    let mut aliases = Vec::new();
    for (kind, catalog, path, key, owner, model) in [
        (
            "openai_compatible",
            None,
            "compatible/v1",
            Some("embedding-fixture-key"),
            Some(requester),
            "fixture-embed",
        ),
        ("ollama", None, "ollama", None, None, "fixture-ollama"),
        (
            "openai_compatible",
            Some("perplexity"),
            "perplexity",
            Some("embedding-fixture-key"),
            Some(requester),
            "fixture-perplexity-embed",
        ),
        (
            "openai_compatible",
            Some("cohere"),
            "compatibility/v1/",
            Some("embedding-fixture-key"),
            Some(requester),
            "fixture-cohere-embed",
        ),
        (
            "openai_compatible",
            Some("fireworks"),
            "fireworks/inference/v1/",
            Some("embedding-fixture-key"),
            Some(requester),
            "accounts/fireworks/models/fixture-embed",
        ),
    ] {
        let code = format!("{}-{marker}", model.replace('/', "-"));
        let provider: i32 = sqlx::query_scalar(
            "INSERT INTO llm_providers(name,provider_type,base_url,api_key,user_id,catalog_code) VALUES($1,$2,$3,$4,$5,$6) RETURNING id",
        ).bind(&code).bind(kind).bind(format!("{base_url}/{path}")).bind(key).bind(owner).bind(catalog)
        .fetch_one(&pool).await.unwrap();
        let llm: i32 = sqlx::query_scalar(
            "INSERT INTO llms(llm_provider_id,code,llm_name,label,primary_capability,service_capabilities,cost_per_input_token,cost_per_output_token)
             VALUES($1,$2,$3,'Embedding fixture','embedding','[\"embedding\"]',2000,0) RETURNING id",
        ).bind(provider).bind(&code).bind(model).fetch_one(&pool).await.unwrap();
        sqlx::query(
            "INSERT INTO llm_profiles(code,label,created_at,updated_at,vector_llm_id)
             VALUES($1,'Embedding fixture',now(),now(),$2)",
        )
        .bind(&code)
        .bind(llm)
        .execute(&pool)
        .await
        .unwrap();
        aliases.push(format!("{code}/embedding/default"));
    }
    let [openai, ollama, perplexity, cohere, fireworks]: [String; 5] = aliases.try_into().unwrap();
    let state = AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: None,
        shutdown: CancellationToken::new(),
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!(
        "http://{}/api/profile/openai/embeddings",
        listener.local_addr().unwrap()
    );
    let api = tokio::spawn(async move {
        axum::serve(listener, routes().with_state(state))
            .await
            .unwrap()
    });
    let transport = provider_transport().unwrap();
    let client = transport.inner().unwrap();
    let request = |bearer: &str, body: Value| {
        client
            .post(&url)
            .bearer_auth(bearer)
            .header("content-type", "application/json")
            .body(body.to_string())
            .send()
    };
    for model in [&openai, &cohere, &fireworks] {
        let response = request(
            &bearer,
            json!({"model":model,"input":[" first ","second"],"dimensions":2,"user":"ignored"}),
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{}", response.status());
        let id: Uuid = response.headers()["x-galaris-llm-call-id"]
            .to_str()
            .unwrap()
            .parse()
            .unwrap();
        let body: Value = serde_json::from_slice(&response.bytes().await.unwrap()).unwrap();
        assert_eq!(
            body,
            json!({"object":"list", "model":model,
                "data":[{"index":0,"object":"embedding","embedding":[1.0,0.0]},
                        {"index":1,"object":"embedding","embedding":[0.0,1.0]}],
                "usage":{"prompt_tokens":8,"total_tokens":9,"cost":0.027,"fixture_extra":true},
            })
        );
        assert_eq!(
            journal(&pool, id).await,
            json!({
                "purpose":"profile.embedding", "status":"completed", "stream":false,
                "requester_user_id":requester, "has_token_label":true, "agent_run_id":null,
                "requested_model":model, "effective_model":"fixture-effective", "upstream_request_id":"embedding-receipt",
                "input_tokens":8,"output_tokens":0,"total_tokens":9,"cost":0.027,"cost_estimated":false,
                "source":"provider", "events":2, "released":true,
            })
        );
    }
    let response = request(
        &bearer,
        json!({"model":ollama,"input":"one","encoding_format":"base64"}),
    )
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::OK, "{}", response.status());
    let id: Uuid = response.headers()["x-galaris-llm-call-id"]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    let body: Value = serde_json::from_slice(&response.bytes().await.unwrap()).unwrap();
    assert_eq!(
        body["data"][0],
        json!({"index":0,"object":"embedding","embedding":"AACAPwAAAL8="})
    );
    let stored = journal(&pool, id).await;
    assert_eq!(stored["cost"], 0.016);
    assert_eq!(stored["cost_estimated"], true);
    assert_eq!(stored["source"], "pricing");
    assert_eq!(stored["effective_model"], "fixture-ollama");
    let provider: String = sqlx::query_scalar("SELECT provider_code FROM llm_calls WHERE id=$1")
        .bind(id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(provider, "ollama");

    let legacy = request(
        &bearer,
        json!({"model":perplexity,"input":["first","second"],"dimensions":2}),
    )
    .await
    .unwrap();
    assert_eq!(legacy.status(), StatusCode::OK);
    let id: Uuid = legacy.headers()["x-galaris-llm-call-id"]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    let body: Value = serde_json::from_slice(&legacy.bytes().await.unwrap()).unwrap();
    assert_eq!(body["data"][0]["embedding"], json!([1.0, 0.0]));
    assert_eq!(journal(&pool, id).await["status"], "completed");
    for (body, rows, width) in [
        (
            json!({"model":openai,"input":"wide","dimensions":16001}),
            1,
            16_001,
        ),
        (json!({"model":openai,"input":vec!["one"; 2049]}), 2049, 2),
    ] {
        let response = request(&bearer, body).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let result: Value = serde_json::from_slice(&response.bytes().await.unwrap()).unwrap();
        assert_eq!(result["data"].as_array().unwrap().len(), rows);
        assert_eq!(
            result["data"][rows - 1]["embedding"]
                .as_array()
                .unwrap()
                .len(),
            width
        );
    }
    for (bearer, body, status) in [
        (
            &other_bearer,
            json!({"model":openai,"input":"first"}),
            StatusCode::NOT_FOUND,
        ),
        (
            &other_bearer,
            json!({"model":cohere,"input":"first"}),
            StatusCode::NOT_FOUND,
        ),
        (
            &other_bearer,
            json!({"model":fireworks,"input":"first"}),
            StatusCode::NOT_FOUND,
        ),
        (
            &bearer,
            json!({"model":openai,"input":"   "}),
            StatusCode::BAD_GATEWAY,
        ),
        (
            &bearer,
            json!({"model":openai,"input":["duplicate","second"]}),
            StatusCode::BAD_GATEWAY,
        ),
        (
            &bearer,
            json!({"model":openai,"input":"wrong width","dimensions":2}),
            StatusCode::BAD_GATEWAY,
        ),
        (
            &bearer,
            json!({"model":openai,"input":"overflow","encoding_format":"base64"}),
            StatusCode::BAD_GATEWAY,
        ),
    ] {
        assert_eq!(request(bearer, body).await.unwrap().status(), status);
    }
    // Same physical provider as a document retrieval batch. One call holds the
    // slot while two more wait, one of whom loses access before dispatch.
    sqlx::query("UPDATE llm_providers SET max_concurrent_calls=1 WHERE name=$1")
        .bind(format!("fixture-ollama-{marker}"))
        .execute(&pool)
        .await
        .unwrap();
    let holding = tokio::spawn(request(&bearer, json!({"model":ollama,"input":"hold"})));
    tokio::time::timeout(Duration::from_secs(5), entered.notified())
        .await
        .unwrap();
    let waiting = tokio::spawn(request(&bearer, json!({"model":ollama,"input":"one"})));
    let revoked = tokio::spawn(request(
        &other_bearer,
        json!({"model":ollama,"input":"one"}),
    ));
    tokio::time::sleep(Duration::from_millis(350)).await;
    assert!(
        !waiting.is_finished() && !revoked.is_finished(),
        "queued embeddings must wait for the live provider"
    );
    sqlx::query(
        "DELETE FROM role_privileges WHERE role_id IN (SELECT role_id FROM assignments WHERE user_id=$1)",
    ).bind(other_requester).execute(&pool).await.unwrap();
    release.notify_one();
    for (response, status) in [
        (holding, StatusCode::OK),
        (waiting, StatusCode::OK),
        (revoked, StatusCode::FORBIDDEN),
    ] {
        let response = tokio::time::timeout(Duration::from_secs(5), response)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(response.status(), status);
        if status == StatusCode::OK {
            let id = response.headers()["x-galaris-llm-call-id"]
                .to_str()
                .unwrap()
                .parse()
                .unwrap();
            let trace = journal(&pool, id).await;
            assert_eq!(trace["cost"], 0.016);
            assert_eq!(trace["released"], true);
        }
    }
    assert_eq!(
        request(&other_bearer, json!({"model":ollama,"input":"one"}))
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    sqlx::query("UPDATE llm_providers SET catalog_code='huggingface' WHERE name=$1")
        .bind(format!("fixture-embed-{marker}"))
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        request(&bearer, json!({"model":openai,"input":"first"}))
            .await
            .unwrap()
            .status(),
        StatusCode::BAD_GATEWAY
    );
    assert_eq!(
        request(&bearer, json!({"model":ollama,"input":"missing model"}))
            .await.unwrap().status(),
        StatusCode::BAD_GATEWAY
    );
    assert_eq!(calls.load(Ordering::SeqCst), 13);
    let trace: Value = sqlx::query_scalar(
        "SELECT t.payload FROM failure_incidents i
         JOIN failure_incident_traces t ON t.incident_id=i.id
         JOIN llm_calls c ON c.id=i.llm_call_id
         WHERE c.requester_user_id=$1 AND i.error_code='404' AND i.provider_code='ollama'",
    ).bind(requester).fetch_one(&pool).await.unwrap();
    assert_eq!(trace["embedding"]["http_status"], 404);
    assert_eq!(trace["embedding"]["input_count"], 1);
    assert!(!trace.to_string().contains("private-synthetic-detail"));
    let failures = sqlx::query_as::<_, (i64, i64)>(
        "SELECT count(*), count(*) FILTER (WHERE input_tokens=8 AND cost=0.027)
         FROM llm_calls WHERE requester_user_id=$1 AND status='failed' AND purpose='profile.embedding'",
    ).bind(requester).fetch_one(&pool).await.unwrap();
    assert_eq!(failures, (6, 1));
    let socket = tokio::net::TcpSocket::new_v4().unwrap();
    socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    sqlx::query("UPDATE llm_providers SET base_url=$1 WHERE name=$2")
        .bind(format!("http://{}/private-route", socket.local_addr().unwrap()))
        .bind(format!("fixture-ollama-{marker}"))
        .execute(&pool)
        .await
        .unwrap();
    let refused = request(&bearer, json!({"model":ollama,"input":"private-input"}))
        .await
        .unwrap();
    assert_eq!(refused.status(), StatusCode::BAD_GATEWAY);
    let body: Value = serde_json::from_slice(&refused.bytes().await.unwrap()).unwrap();
    assert_eq!(body["detail"], crate::app::inference::embedding::CONNECTION_FAILED);
    let recorded: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM failure_incidents i JOIN llm_calls c ON c.id=i.llm_call_id
         WHERE c.requester_user_id=$1 AND c.provider_code='ollama' AND i.error_code='connection'",
    ).bind(requester).fetch_one(&pool).await.unwrap();
    assert_eq!(recorded, 1);
    sqlx::query("UPDATE llm_providers SET deleted_at=clock_timestamp() WHERE name = ANY($1)")
        .bind([
            format!("fixture-embed-{marker}"),
            format!("fixture-ollama-{marker}"),
            format!("fixture-perplexity-embed-{marker}"),
            format!("fixture-cohere-embed-{marker}"),
            format!("accounts-fireworks-models-fixture-embed-{marker}"),
        ])
        .execute(&pool)
        .await
        .unwrap();
    api.abort();
    provider_server.abort();
}

async fn journal(pool: &PgPool, id: Uuid) -> Value {
    sqlx::query_scalar(
        "SELECT jsonb_build_object('purpose',purpose,'status',status,'stream',stream,
            'requester_user_id',requester_user_id,'has_token_label',api_token_label IS NOT NULL,
            'agent_run_id',agent_run_id,'requested_model',requested_model,'effective_model',effective_model,
            'upstream_request_id',upstream_request_id,'input_tokens',input_tokens,'output_tokens',output_tokens,
            'total_tokens',total_tokens,'cost',cost,'cost_estimated',cost_estimated,'source',usage->'_galaris_cost'->'source',
            'events',(SELECT count(*) FROM llm_call_events WHERE call_id=c.id),
            'released',NOT EXISTS(SELECT 1 FROM llm_provider_permits WHERE call_id=c.id))
         FROM llm_calls c WHERE id=$1",
    ).bind(id).fetch_one(pool).await.unwrap()
}
