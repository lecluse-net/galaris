use crate::app::inference::rig::ProviderProtocol as _;
use crate::app::llm::{provider_catalog, provider_resources::standard_models};
use serde_json::{Value, json};
use crate::app::inference::probe::test_decision;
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
    let models = standard_models(&url, Some("test-key"), "decision", None, "decision")
        .await
        .unwrap();
    assert_eq!(models.len(), 1);
    assert_eq!(models[0]["id"], "choice-latest");
    assert_eq!(models[0]["description"], "Synthetic classifier");
    assert!(
        standard_models(&base, None, "decision", None, "decision")
            .await
            .unwrap()
            .is_empty()
    );
    let ollama = standard_models(&base, None, "ollama", None, "decision")
        .await
        .unwrap();
    assert_eq!(ollama.len(), 1);
    assert_eq!(ollama[0]["id"], "choice:v1");
    let chat = standard_models(&format!("{base}/v1/"), None, "ollama", None, "chat")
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

#[test]
fn registered_chat_profiles_route_to_their_own_transport() {
    use crate::app::inference::rig::RigProtocol;
    let mut codes = std::collections::BTreeSet::new();
    for profile in provider_catalog::PROFILES {
        assert!(
            codes.insert(profile.code),
            "duplicate profile {}",
            profile.code
        );
        let route = RigProtocol::for_provider(profile.provider_type, Some(profile.code));
        if profile.adapter.account.is_some() {
            assert!(route.is_err(), "OAuth must not use an API key");
        } else if profile.capabilities.contains(&"chat") {
            assert_eq!(
                route.unwrap(),
                crate::app::inference::adapters::by_code(Some(profile.code)).protocol.unwrap(),
                "{}",
                profile.code
            );
        } else {
            assert!(route.is_err(), "{}", profile.code);
        }
    }
    assert!(RigProtocol::for_provider("openai_compatible", Some("missing")).is_err());
    assert!(RigProtocol::for_provider("openai_compatible", None).is_ok());
}
