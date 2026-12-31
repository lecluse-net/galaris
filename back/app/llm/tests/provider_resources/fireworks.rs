use axum::{Json, Router, http::HeaderMap};
use serde_json::json;
use tokio::net::TcpListener;

const CHAT_MODEL: &str = "accounts/fireworks/models/qwen3-235b-a22b";

#[tokio::test]
async fn fireworks_catalog_classifies_remote_models_on_the_saved_path() {
    use crate::{
        app::llm::{provider_admin, provider_catalog, provider_resources},
        core::http::AppState,
    };
    use axum::routing::get;

    let profile = provider_catalog::by_code("fireworks").unwrap();
    assert_eq!(profile.models_dev_id, Some("fireworks-ai"));
    assert_eq!(
        profile.capabilities,
        ["chat", "vision", "image_generation", "embedding"]
    );
    assert!(provider_catalog::by_endpoint("HTTPS://API.FIREWORKS.AI/INFERENCE/V1/").is_some());
    let router = Router::new().route(
        "/custom/V1/models",
        get(|headers: HeaderMap| async move {
            assert_eq!(headers["authorization"], "Bearer synthetic-fireworks-key");
            Json(json!({"data":[
                {"id":CHAT_MODEL,"architecture":{"input_modalities":["text","image"],"output_modalities":["text"]}},
                {"id":"accounts/fireworks/models/fixture-embed","architecture":{"input_modalities":["text"],"output_modalities":["embeddings"]}},
                {"id":"accounts/fireworks/models/SSD-1B","architecture":{"input_modalities":["text"],"output_modalities":["image"]}},
            ]}))
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut provider = provider_admin::preview(profile).unwrap();
    provider.base_url = format!("http://{}/custom/V1/", listener.local_addr().unwrap());
    provider.api_key = Some("synthetic-fireworks-key".into());
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let state = AppState {
        pool: sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://unused@127.0.0.1:1/unused")
            .unwrap(),
        encryption: None,
        secure_cookies: false,
        shutdown: tokio_util::sync::CancellationToken::new(),
    };
    for (capability, id) in [
        ("chat", CHAT_MODEL),
        ("vision", CHAT_MODEL),
        ("embedding", "accounts/fireworks/models/fixture-embed"),
        ("image_generation", "accounts/fireworks/models/SSD-1B"),
    ] {
        let rows = provider_resources::discover_live(&state, &provider, capability)
            .await
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["id"], id);
    }
    assert!(
        provider_resources::discover_live(&state, &provider, "transcription")
            .await
            .is_err()
    );
    server.abort();
}
