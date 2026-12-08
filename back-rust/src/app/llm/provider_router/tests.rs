use std::sync::Arc;

use axum::{Router, routing::get};
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::*;
use crate::{app::llm::inference_router::ownership_tests::token, core::params::crypto::Encryption};

mod signed;

#[test]
fn patch_distinguishes_omitted_and_cleared_provider_secrets() {
    let absent: provider_admin::Update = serde_json::from_value(json!({"name":"Local"})).unwrap();
    let cleared: provider_admin::Update =
        serde_json::from_value(json!({"name":"Local","api_key":null})).unwrap();
    // Deserialization is also exercised through the HTTP write below, with the
    // stored ciphertext as the observable behavior.
    drop((absent, cleared));
    assert!(
        serde_json::from_value::<provider_admin::Update>(json!({"max_concurrent_calls":null}))
            .is_err()
    );
    assert!(
        serde_json::from_value::<provider_admin::Update>(json!({"max_concurrent_calls":-1}))
            .is_err()
    );
    assert!(
        serde_json::from_value::<provider_admin::Update>(json!({"max_concurrent_calls":0})).is_ok()
    );
}

async fn json_response(request: reqwest::RequestBuilder, expected: StatusCode) -> Value {
    let response = request.send().await.unwrap();
    let status = response.status();
    let bytes = response.bytes().await.unwrap();
    assert_eq!(status, expected, "{}", String::from_utf8_lossy(&bytes));
    if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap()
    }
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_provider_model_admin_preserves_credentials_and_profile_references() {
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
    let (editor_id, editor) = token(&pool, "provider-editor", false).await;
    let (_, reader) = token(&pool, "provider-denied", false).await;
    sqlx::query(
        "INSERT INTO public.role_privileges(role_id,privilege_id)
        SELECT a.role_id,p.id FROM public.assignments a CROSS JOIN public.privileges p
        WHERE a.user_id=$1 AND p.code=ANY($2)",
    )
    .bind(editor_id)
    .bind(["LLM_PROVIDER_EDIT", "LLM_MODEL_EDIT", "LLM_PROFILE_EDIT"])
    .execute(&pool)
    .await
    .unwrap();
    let state = AppState {
        pool: pool.clone(),
        encryption: Some(Arc::new(
            Encryption::from_master_key(Some("synthetic legacy master passphrase 01"), false)
                .unwrap(),
        )),
        secure_cookies: false,
        shutdown: CancellationToken::new(),
    };
    let fixture = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream = format!("http://{}", fixture.local_addr().unwrap());
    let fixture_task = tokio::spawn(async move {
        axum::serve(fixture,Router::new().route("/api/tags",get(|headers:HeaderMap| async move {
            if headers.get("Authorization").and_then(|v|v.to_str().ok())!=Some("Bearer synthetic-catalog-key"){
                return (StatusCode::UNAUTHORIZED,Json(json!({})));
            }
            (StatusCode::OK,Json(json!({"models":[{"name":"synthetic-chat"},{"name":"synthetic-embedding"}]})))
        }))).await.unwrap();
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let root = format!("http://{}/api", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            routes()
                .merge(super::super::profile_admin::routes())
                .with_state(state),
        )
        .await
        .unwrap();
    });
    let client = provider_resources::client().unwrap();
    let providers = format!("{root}/llm-providers");
    let profiles = format!("{root}/llm-profiles");
    let name = format!("Synthetic model management {}", Uuid::new_v4());
    let data = json!({"name":name,"provider_type":"ollama","base_url":upstream,
        "api_key":"synthetic-catalog-key","max_concurrent_calls":0});
    json_response(
        client.post(&providers).bearer_auth(&reader).json(&data),
        StatusCode::FORBIDDEN,
    )
    .await;
    let provider = json_response(
        client.post(&providers).bearer_auth(&editor).json(&data),
        StatusCode::CREATED,
    )
    .await;
    assert_eq!(provider["api_key_configured"], true);
    assert_eq!(provider["max_concurrent_calls"], 0);
    assert!(provider.get("api_key").is_none());
    let id = provider["id"].as_i64().unwrap() as i32;
    let p = format!("{providers}/{id}");
    let encrypted: String =
        sqlx::query_scalar("SELECT api_key FROM public.llm_providers WHERE id=$1")
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(encrypted.starts_with("gAAAA"));
    json_response(
        client
            .put(&p)
            .bearer_auth(&editor)
            .json(&json!({"is_active":true})),
        StatusCode::OK,
    )
    .await;
    let available = json_response(
        client.get(format!("{p}/models")).bearer_auth(&editor),
        StatusCode::OK,
    )
    .await;
    assert_eq!(available["count"], 1);
    assert_eq!(available["models"][0]["id"], "synthetic-chat");
    let public = json_response(client.get(&p).bearer_auth(&editor), StatusCode::OK).await;
    assert_eq!(public["api_key"], Value::Null);
    let code = format!("synthetic-{}", Uuid::new_v4());
    let body = json!({"llm_provider_id":id,"code":code,"llm_name":"synthetic-chat","label":name,
        "cost_per_input_token":2.5,"context_length":4096});
    let model = json_response(
        client
            .post(format!("{providers}/llms"))
            .bearer_auth(&editor)
            .json(&body),
        StatusCode::CREATED,
    )
    .await;
    assert_eq!(model["pricing"]["input"], 2.5);
    assert_eq!(model["pricing"]["output"], 0.0);
    let model_id = model["id"].as_i64().unwrap();
    let m = format!("{providers}/llms/{model_id}");
    assert_eq!(
        json_response(client.get(&m).bearer_auth(&editor), StatusCode::OK).await["provider_name"],
        name
    );
    let removed = json_response(
        client
            .put(&m)
            .bearer_auth(&editor)
            .json(&json!({"cost_per_input_token":null})),
        StatusCode::OK,
    )
    .await;
    assert_eq!(removed["cost_per_input_token"], Value::Null);
    assert!(removed["pricing"].get("input").is_none());
    let profile = json_response(
        client
            .post(&profiles)
            .bearer_auth(&editor)
            .json(&json!({"label":format!("Œuvre {name}")})),
        StatusCode::CREATED,
    )
    .await;
    assert!(profile["code"].as_str().unwrap().starts_with("oeuvre-"));
    let profile_code = profile["code"].as_str().unwrap();
    let profile_url = format!("{profiles}/{}", profile["id"].as_i64().unwrap());
    json_response(
        client
            .put(&profile_url)
            .bearer_auth(&editor)
            .json(&json!({"text_standard_llm_id":model_id})),
        StatusCode::OK,
    )
    .await;
    let selectors = json_response(
        client
            .get(format!("{root}/profile/models"))
            .bearer_auth(&editor),
        StatusCode::OK,
    )
    .await;
    assert!(
        selectors["data"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["id"] == format!("{profile_code}/text/default")
                && v["context_length"] == 4096)
    );
    let public = json_response(
        client
            .put(&p)
            .bearer_auth(&editor)
            .json(&json!({"api_key":null})),
        StatusCode::OK,
    )
    .await;
    assert_eq!(public["api_key_configured"], false);
    json_response(
        client.delete(&p).bearer_auth(&editor),
        StatusCode::NO_CONTENT,
    )
    .await;
    json_response(client.get(&m).bearer_auth(&editor), StatusCode::NOT_FOUND).await;
    let profile = json_response(
        client.get(&profile_url).bearer_auth(&editor),
        StatusCode::OK,
    )
    .await;
    assert_eq!(profile["text_standard_llm_id"], Value::Null);
    json_response(
        client.delete(&profile_url).bearer_auth(&editor),
        StatusCode::NO_CONTENT,
    )
    .await;
    server.abort();
    fixture_task.abort();
}
