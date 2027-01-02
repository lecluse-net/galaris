use serde_json::{Value, json};

const MODEL: &str = "openai/gpt-oss-120b";

#[tokio::test]
async fn together_discovers_chat_models_on_the_exact_saved_endpoint() {
    use crate::{
        app::llm::{provider_admin, provider_catalog, provider_resources},
        core::http::AppState,
    };
    use axum::{Json, Router, http::HeaderMap, routing::get};

    async fn catalog(headers: HeaderMap) -> Json<Value> {
        assert_eq!(headers["authorization"], "Bearer synthetic-together-key");
        Json(json!([
            {"id":MODEL, "architecture":{"input_modalities":["text"],"output_modalities":["text"]}},
            {"id":"embedding-only", "architecture":{"output_modalities":["embeddings"]}},
        ]))
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}/together/V1/", listener.local_addr().unwrap());
    let app = Router::new().route("/together/V1/models", get(catalog));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let state = AppState {
        pool: sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://unused@127.0.0.1:1/unused")
            .unwrap(),
        encryption: None,
        secure_cookies: false,
        shutdown: tokio_util::sync::CancellationToken::new(),
    };
    let profile = provider_catalog::by_code("together").unwrap();
    let mut provider = provider_admin::preview(profile).unwrap();
    provider.base_url = base_url;
    provider.api_key = Some("synthetic-together-key".into());
    let rows = provider_resources::discover_live(&state, &provider, "chat")
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["id"], MODEL);
    assert_eq!(rows[0]["service_capabilities"], json!(["chat"]));
    assert!(
        provider_resources::discover_live(&state, &provider, "transcription")
            .await
            .is_err()
    );
    server.abort();
}
