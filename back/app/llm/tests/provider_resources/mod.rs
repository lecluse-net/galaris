#[tokio::test]
async fn decision_discovery_and_explicit_probe_use_the_configured_protocol() {
    use axum::{
        Json, Router,
        http::HeaderMap,
        routing::{get, post},
    };
    use tokio::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let (tx, mut calls) = tokio::sync::mpsc::unbounded_channel();
    let server = Router::new()
        .route("/service/v1/models", get(|headers: HeaderMap| async move {
            assert_eq!(headers["authorization"], "Bearer test-key");
            Json(json!({"models":[{"name":"choice-latest","description":"Synthetic classifier"}]}))
        }))
        .route("/api/tags", get(|| async {
            Json(json!({"models":[{"name":"choice:v1","capabilities":["decision"]},
                                  {"name":"synthetic-chat","capabilities":["completion"]},
                                  {"name":"legacy"}]}))
        }))
        .route("/{*path}", post(move |headers: HeaderMap, Json(body): Json<Value>| async move {
            tx.send((headers, body.clone())).unwrap();
            let choice = if body["model"] == "broken" { "unknown" } else { "blue" };
            Json(json!({"model":"fixture","answers":{"color":{"choice":choice}}}))
        }));
    let task = tokio::spawn(async move { axum::serve(listener, server).await.unwrap() });
    let url = format!("{base}/service/v1/systemone");
    let models = decision_models(&url, Some("test-key")).await.unwrap();
    assert_eq!(models.len(), 1);
    assert_eq!(models[0]["id"], "choice-latest");
    assert_eq!(models[0]["description"], "Synthetic classifier");
    assert!(decision_models(&base, None).await.unwrap().is_empty());
    let ollama = standard_models(&base, None, "ollama", None, "decision")
        .await
        .unwrap();
    assert_eq!(ollama.len(), 1);
    assert_eq!(ollama[0]["id"], "choice:v1");
    let chat = standard_models(&base, None, "ollama", None, "chat")
        .await
        .unwrap();
    assert_eq!(chat.len(), 2);
    assert!(chat.iter().all(|m| m["id"] != "choice:v1"));
    assert!(calls.try_recv().is_err());
    assert_eq!(
        test_decision(&url, Some("test-key"), Some("choice-latest"))
            .await
            .unwrap(),
        "fixture"
    );
    let (headers, body) = calls.try_recv().unwrap();
    assert_eq!(headers["authorization"], "Bearer test-key");
    assert_eq!(body["model"], "choice-latest");
    assert_eq!(
        body["questions"]["color"]["criteria"]
            .as_object()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(test_decision(&base, None, None).await.unwrap(), "fixture");
    let (headers, body) = calls.try_recv().unwrap();
    assert!(!headers.contains_key("authorization"));
    assert!(body.get("model").is_none());
    assert!(test_decision(&url, None, Some("broken")).await.is_err());
    task.abort();
}

use super::*;

#[test]
fn video_is_an_input_only_even_when_the_provider_lists_video_outputs() {
    assert!(super::super::provider_catalog::by_code("byteplus").is_none());
    assert!(validate_capability("video_generation").is_err());
    assert!(validate_capability("video_understanding").is_ok());
    let resource = |outputs: Value| json!({
        "id": "synthetic/multimodal",
        "architecture": {"input_modalities": ["text", "video"], "output_modalities": outputs}
    });
    assert!(model_from_wire(&resource(json!(["video"])), false).is_none());
    let model = model_from_wire(&resource(json!(["text", "video"])), false).unwrap();
    assert!(capability_matches(&model, "video_understanding"));
    assert!(has_flag(&model["modalities"], "output_text"));
    assert!(model["modalities"].get("output_video").is_none());
    assert!(!list_contains(&model["known_modalities"], "output_video"));
}

#[test]
fn compatible_catalog_preserves_units_modalities_and_model_names() {
    let model = model_from_wire(&json!({
        "id":"owner/model / opaque",
        "pricing":{"prompt":"0.000002","completion":"0.000003","input_cache_read":"0"},
        "architecture":{"input_modalities":["text","image","pdf"],"output_modalities":["text"]},
        "context_length":2048, "top_provider":{"context_length":1024},
    }), false).unwrap();
    assert_eq!(model["id"], "owner/model / opaque");
    assert_eq!(
        model["pricing"],
        json!({"input":2.0,"output":3.0,"cached_input":0.0})
    );
    assert_eq!(model["context_length"], 1024);
    assert!(capability_matches(&model, "vision"));
    assert_eq!(model["modalities"]["input_file"], true);
    assert!(!capability_matches(&model, "embedding"));
}

#[tokio::test]
async fn live_discovery_enriches_unknown_modalities_and_keeps_codex_variants() {
    use axum::{Json, Router, routing::get};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/api.json", listener.local_addr().unwrap());
    let router = Router::new().route("/api.json", get(|| async {
        Json(json!({"openai":{"models":{
            "catalog/model":{"cost":{"input":2},"modalities":{"input":["text","image","pdf"],"output":["text","audio"]}},
            "catalog/model:fast":{"cost":{"input":999}},
        }}}))
    }));
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let catalog = bridge::models_dev::Catalog::for_test(&url);

    let mut codex = [resource(
        "catalog/model:fast",
        "Model Fast",
        "model",
        "provider",
    )];
    codex[0]["modalities"] = directional(&json!(["text"]), &json!(["text"]), false);
    codex[0]["known_modalities"] = json!(["input_text", "input_image", "output_text"]);
    enrich_provider_models(&catalog, &bridge::openai::CHATGPT_PROFILE, &mut codex, false).await;
    assert_eq!(codex[0]["id"], "catalog/model:fast");
    assert_eq!(codex[0]["name"], "Model Fast");
    assert_eq!(codex[0]["pricing"]["input"], 2.0);
    assert_eq!(codex[0]["modalities"]["input_image"], false);
    assert_eq!(codex[0]["modalities"]["input_file"], true);
    assert_eq!(codex[0]["modalities"]["output_audio"], true);
    assert!(list_contains(&codex[0]["known_modalities"], "output_audio"));

    let generic = model_from_wire(
        &json!({"id":"catalog/model","architecture":{
            "input_modalities":[],"output_modalities":[],
        }}),
        false,
    )
    .unwrap();
    let mut ordinary = [
        generic.clone(),
        resource("catalog/model:fast", "Model", "model", "provider"),
    ];
    assert!(generic["modalities"].is_null());
    assert_eq!(generic["known_modalities"], json!([]));
    enrich_provider_models(&catalog, &bridge::openai::API_PROFILE, &mut ordinary, false).await;
    assert_eq!(ordinary[0]["modalities"]["input_image"], true);
    assert_eq!(ordinary[1]["pricing"]["input"], 999.0);
    server.abort();
}

#[tokio::test]
async fn discovery_versions_explicit_perplexity_only_and_preserves_nvidia_and_xai_paths() {
    use axum::{Json, Router, extract::OriginalUri, http::HeaderMap, routing::get};

    async fn catalog(OriginalUri(uri): OriginalUri, headers: HeaderMap) -> Json<Value> {
        assert_eq!(headers["authorization"], "Bearer synthetic-only");
        let id = match uri.path() {
            "/old/v1/models" => "sonar-versioned",
            "/old/models" => "sonar-custom",
            path => panic!("unexpected path {path}"),
        };
        Json(json!({"data":[{"id":id}]}))
    }

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let root = format!("http://{}/old", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(listener, Router::new().route("/{*path}", get(catalog)))
            .await
            .unwrap();
    });
    let state = AppState {
        pool: sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://unused@127.0.0.1:1/unused")
            .unwrap(),
        encryption: None,
        secure_cookies: false,
        shutdown: tokio_util::sync::CancellationToken::new(),
    };
    let mut provider = provider_admin::preview(&bridge::perplexity::PROVIDER_PROFILE).unwrap();
    provider.api_key = Some("synthetic-only".into());
    for endpoint in [root.clone(), format!("{root}/v1/")] {
        provider.base_url = endpoint;
        let models = discover_live(&state, &provider, "chat").await.unwrap();
        assert_eq!(models.len(), 1);
        assert_eq!(models[0]["id"], "sonar-versioned");
    }
    provider.catalog_code = None;
    provider.base_url = root.clone();
    let models = discover_live(&state, &provider, "chat").await.unwrap();
    assert_eq!(models.len(), 1);
    assert_eq!(models[0]["id"], "sonar-custom");
    for (profile, endpoint) in [
        (
            &bridge::nvidia::PROVIDER_PROFILE,
            "https://integrate.api.nvidia.com/v1",
        ),
        (&bridge::xai::PROVIDER_PROFILE, "https://api.x.ai/v1"),
    ] {
        let mut configured = provider_admin::preview(profile).unwrap();
        assert_eq!(configured.base_url, endpoint);
        assert_eq!(configured.capabilities(), &["chat"]);
        configured.api_key = Some("synthetic-only".into());
        configured.base_url = format!("{root}/");
        let models = discover_live(&state, &configured, "chat").await.unwrap();
        assert_eq!(models.len(), 1);
        assert_eq!(models[0]["id"], "sonar-custom");
    }
    server.abort();
}

#[tokio::test]
async fn cohere_compatibility_catalog_discovers_only_the_admitted_capability() {
    use axum::{Json, Router, http::HeaderMap, routing::get};

    async fn catalog(headers: HeaderMap) -> Json<Value> {
        assert_eq!(headers["authorization"], "Bearer synthetic-cohere-key");
        Json(json!({"data":[
            {"id":"command-a-reasoning-08-2025","architecture":{
                "input_modalities":["text"],"output_modalities":["text"]}},
            {"id":"fixture-cohere-embed","architecture":{
                "input_modalities":["text"],"output_modalities":["embeddings"]}},
            {"id":"fixture-rerank","architecture":{
                "input_modalities":["text"],"output_modalities":["rankings"]}},
        ]}))
    }

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!(
        "http://{}/compatibility/v1/",
        listener.local_addr().unwrap()
    );
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            Router::new().route("/compatibility/v1/models", get(catalog)),
        )
        .await
        .unwrap();
    });
    let state = AppState {
        pool: sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://unused@127.0.0.1:1/unused")
            .unwrap(),
        encryption: None,
        secure_cookies: false,
        shutdown: tokio_util::sync::CancellationToken::new(),
    };
    let mut provider = provider_admin::preview(&bridge::cohere::PROVIDER_PROFILE).unwrap();
    assert_eq!(provider.base_url, "https://api.cohere.com/compatibility/v1");
    assert_eq!(provider.capabilities(), &["chat", "embedding"]);
    provider.base_url = url;
    provider.api_key = Some("synthetic-cohere-key".into());
    for (capability, expected) in [
        ("chat", "command-a-reasoning-08-2025"),
        ("embedding", "fixture-cohere-embed"),
    ] {
        let rows = discover_live(&state, &provider, capability).await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["id"], expected);
        assert_eq!(rows[0]["service_capabilities"], json!([capability]));
    }
    assert!(discover_live(&state, &provider, "rerank").await.is_err());
    server.abort();
}
