use super::standard_models;
use axum::{Json, Router, http::{HeaderMap, StatusCode}, routing::get};
use serde_json::{Value, json};

#[tokio::test]
async fn decision_catalog_projects_supported_models_and_accepts_missing_catalogs() {
    async fn catalog(headers: HeaderMap) -> Json<Value> {
        assert_eq!(headers["authorization"], "Bearer synthetic-key");
        Json(json!({"models": [
            {"id":"choice", "architecture":{"output_modalities":["Decisions"]}},
            {"id":"text", "architecture":{"output_modalities":["text"]}},
            {"name":"legacy"}
        ]}))
    }

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = Router::new()
        .route("/v1/models", get(catalog))
        .route("/denied/v1/models", get(|| async { StatusCode::FORBIDDEN }));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let discover = |base: String| async move {
        standard_models(&base, Some("synthetic-key"), "decision", None, "decision").await
    };
    let models = discover(format!("{base}/v1/systemone")).await.unwrap();
    assert_eq!(models.len(), 2);
    assert_eq!(models[0]["id"], "choice");
    assert_eq!(models[1]["id"], "legacy");
    for model in models {
        assert_eq!(model["service_capabilities"], json!(["decision"]));
    }
    assert!(discover(format!("{base}/missing")).await.unwrap().is_empty());
    assert!(discover(format!("{base}/denied")).await.is_err());
    server.abort();
}
