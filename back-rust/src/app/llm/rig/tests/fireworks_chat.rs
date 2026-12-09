use super::*;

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

#[tokio::test]
async fn fireworks_responses_replay_keeps_local_text_without_sending_stored_item_ids() {
    let reply = json!({
        "id":"resp_fireworks_synthetic", "object":"response", "model":CHAT_MODEL,
        "status":"completed",
        "output":[
            {"type":"reasoning","id":"rs_remote_only", "encrypted_content":"opaque-synthetic",
                "summary":[{"type":"summary_text","text":"Synthetic reasoning."}]},
            {"type":"message","id":"msg_remote_only","role":"assistant","status":"completed",
                "content":[{"type":"output_text","text":"Previous answer.","annotations":[]}]}
        ],
        "usage":{"input_tokens":11,"output_tokens":5,"total_tokens":16}
    });
    let wire = event_stream(vec![
        json!({"type":"response.output_item.done","output_index":0,"item":reply["output"][0]}),
        json!({"type":"response.output_item.done","output_index":1,"item":reply["output"][1]}),
        json!({"type":"response.completed","response":reply}),
    ]);
    let mut provider = sse_provider(wire).await;
    provider.base_url = provider.base_url.replacen("/v1", "/fireworks/V1", 1);
    let protocol = RigProtocol::for_provider("openai_compatible", Some("fireworks")).unwrap();
    let driver = driver(&provider, protocol, CHAT_MODEL);
    let previous = driver
        .model
        .stream(CompletionRequest::new("Previous question"))
        .unwrap()
        .finish()
        .await
        .unwrap()
        .message()
        .expect("previous provider turn");
    let previous = serde_json::to_string(&previous).unwrap();
    assert!(previous.contains("rs_remote_only") && previous.contains("msg_remote_only"));
    let _first_call = provider.requests.try_recv().unwrap();
    let mut input = request();
    input.history.last_mut().unwrap().role = PromptRole::OutputRetryAssistant;
    input.history.last_mut().unwrap().content = previous;
    let events = driver.stream(input).collect::<Vec<_>>().await;
    assert!(matches!(events.last(), Some(Ok(DriverEvent::Completed(_)))));
    let sent = provider.requests.try_recv().unwrap();
    assert_eq!(sent.path, "/fireworks/V1/responses");
    assert_eq!(sent.body["store"], false);
    let sent = sent.body["input"].to_string();
    assert!(sent.contains("<think>") && sent.contains("Synthetic reasoning."));
    assert!(sent.contains("Previous answer."));
    for rejected in ["rs_remote_only", "msg_remote_only", "opaque-synthetic"] {
        assert!(!sent.contains(rejected));
    }
    assert!(provider.requests.try_recv().is_err());
}

#[tokio::test]
async fn fireworks_chat_preserves_the_bridge_controls_and_uses_flat_capped_effort() {
    let mut provider = sse_provider(chat_fixture(false)).await;
    provider.base_url = provider.base_url.replacen("/v1", "/inference/v1", 1);
    let RigProtocol::Compatible { dialect, .. } =
        RigProtocol::for_provider("openai_compatible", Some("fireworks")).unwrap()
    else {
        panic!("registered Fireworks protocol");
    };
    let driver = driver(
        &provider,
        RigProtocol::Compatible {
            dialect,
            responses: false,
        },
        CHAT_MODEL,
    );
    for (flat, nested, expected) in [
        (None, None, None),
        (Some(Value::Null), Some(json!("high")), None),
        (Some(json!("none")), None, Some("none")),
        (Some(json!("minimal")), None, Some("low")),
        (Some(json!("low")), None, Some("low")),
        (Some(json!("medium")), None, Some("medium")),
        (Some(json!("high")), None, Some("high")),
        (Some(json!("xhigh")), None, Some("max")),
        (Some(json!("max")), None, Some("max")),
        (None, Some(json!("xhigh")), Some("max")),
    ] {
        let mut input = request();
        input.parameters.temperature = Some(3.0);
        input.parameters.top_p = Some(0.7);
        let fields = [
            (
                "prediction",
                json!({"type":"content","content":"Synthetic result."}),
            ),
            ("metadata", json!({"fixture":"synthetic"})),
            ("stream_options", json!({"include_usage":true})),
            ("user", json!("synthetic-owner")),
            ("seed", json!(17)),
            ("stop", json!(["END"])),
            ("presence_penalty", json!(0.2)),
            ("frequency_penalty", json!(-0.2)),
            ("logit_bias", json!({"1":2})),
            ("logprobs", json!(true)),
            ("top_logprobs", json!(2)),
        ];
        input.parameters.additional.extend(
            fields
                .iter()
                .map(|(key, value)| ((*key).into(), value.clone())),
        );
        input
            .parameters
            .additional
            .insert("store".into(), json!(true));
        if let Some(flat) = flat {
            input
                .parameters
                .additional
                .insert("reasoning_effort".into(), flat);
        }
        if let Some(nested) = nested {
            input.parameters.additional.insert(
                "reasoning".into(),
                json!({"effort":nested,"summary":"auto"}),
            );
        }
        driver.validate_request(&input).unwrap();
        let events = driver.stream(input).collect::<Vec<_>>().await;
        let Some(Ok(DriverEvent::Completed(result))) = events.last() else {
            panic!("missing Fireworks Chat completion");
        };
        assert_eq!(result.text, "Réponse.");
        assert_eq!(
            (result.usage.input_tokens, result.usage.output_tokens),
            (12, 4)
        );
        let sent = provider.requests.try_recv().unwrap();
        assert_eq!(sent.path, "/inference/v1/chat/completions");
        assert_eq!(sent.headers["authorization"], "Bearer synthetic-key");
        assert_eq!(sent.body["model"], CHAT_MODEL);
        assert_eq!(sent.body["temperature"], 2.0);
        assert_eq!(sent.body["top_p"], 0.7);
        assert_eq!(sent.body["max_tokens"], 64);
        assert_eq!(sent.body["reasoning_effort"].as_str(), expected);
        assert!(sent.body.get("reasoning").is_none());
        assert!(sent.body.get("store").is_none());
        for (field, value) in fields {
            assert_eq!(sent.body[field], value, "Fireworks Chat control {field}");
        }
        assert!(provider.requests.try_recv().is_err());
    }
    for invalid in [json!("default"), json!({"invalid":true})] {
        let mut input = request();
        input
            .parameters
            .additional
            .insert("reasoning_effort".into(), invalid);
        assert!(matches!(
            driver.validate_request(&input),
            Err(InferenceError::InvalidRequest(_))
        ));
        assert!(provider.requests.try_recv().is_err());
    }
}
