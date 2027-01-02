use std::sync::atomic::{AtomicUsize, Ordering};

use axum::{
    Router,
    http::{HeaderMap, header::AUTHORIZATION},
    response::IntoResponse,
    routing::get,
};

use super::*;

#[test]
fn exact_catalog_identity_beats_alias_and_live_prices_win() {
    let registry = Registry::project(json!({
        "synthetic":{"models":{
            "publisher/model":{"cost":{"input":2.0,"output":6.0}},
            "model":{"cost":{"input":7.0}},
        }}
    })).unwrap();
    let metadata = normalize(
        RESOURCES,
        "publisher/model",
        &registry.provider("synthetic").unwrap().model("publisher/model").unwrap(),
    );
    let mut row = resource("publisher/model", "Live label", "model", "provider");
    row["pricing"] = json!({"input":0.0});
    merge(&mut row, &metadata);
    assert_eq!(row["pricing"], json!({"input":0.0,"output":6.0}));
    assert_eq!(row["name"], "Live label");
}

#[tokio::test]
async fn discovery_reads_the_complete_catalog_beyond_the_old_wire_limit() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/api.json", listener.local_addr().unwrap());
    let router = Router::new().route(
        "/api.json",
        get(|| async {
            let mut payload = " ".repeat(16_000_001);
            payload.push_str(r#"{"synthetic":{"models":{"last":{"cost":{"input":3}}}}}"#);
            payload
        }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let catalog = Catalog::public(RESOURCES).for_test(&url);
    let prices = catalog.prices("synthetic", &["last"]).await.unwrap();
    assert_eq!(prices["last"]["input"], 3.0);
    server.abort();
}

#[tokio::test]
async fn discovery_and_nightly_prices_use_the_correct_catalog_and_cache_policy() {
    // The socket only serves this synthetic catalogue. Production keeps its fixed public URL.
    let requests = Arc::new(AtomicUsize::new(0));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/api.json", listener.local_addr().unwrap());
    let calls = requests.clone();
    let router = Router::new().route(
        "/api.json",
        get(move |headers: HeaderMap| {
            let calls = calls.clone();
            async move {
                assert!(!headers.contains_key(AUTHORIZATION));
                let request = calls.fetch_add(1, Ordering::SeqCst);
                match request {
                    2 | 4 => StatusCode::SERVICE_UNAVAILABLE.into_response(),
                    3 => axum::Json(json!({"error":"invalid response"})).into_response(),
                    _ => axum::Json(json!({
                        "synthetic": {"models": {
                            "example/model": {
                                "name":"Catalogue label", "status":"preview",
                                "release_date":"2026-01-02", "attachment":true,
                                "limit":{"context":65536.5,"output":4096},
                                "modalities":{"input":["text","PDF"],"output":["text","audio"]},
                                "tool_call":true, "structured_output":true, "reasoning":true,
                                "cost":{"input":if request == 0 { 2 } else { 5 },"output":6,
                                        "cache_read":" 0.125 ","cache_write":-3},
                            },
                            "model":{"cost":{"input":99,"output":false}},
                            "empty":{},
                        }},
                        "other":{"models":{"example/model":{"cost":{"input":777}}}},
                    }))
                    .into_response(),
                }
            }
        }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let catalog = Catalog::public(RESOURCES).for_test(&url);

    // Availability, ordering, identity, live zero rates and explicit false flags stay live-owned.
    let mut live = resource("example/model", "", "model", "provider");
    let unknown = resource("service/missing", "live only", "model", "provider");
    live["pricing"] = json!({"input":0.0});
    live["modalities"] = json!({"input_file":false,"output_audio":false});
    live["known_modalities"] = json!(["input_file"]);
    live["capabilities"] = json!({"reasoning":false});
    live["service_capabilities"] = json!(["chat"]);
    let mut rows = vec![live, unknown.clone()];
    assert!(catalog.prices("synthetic", &[]).await.unwrap().is_empty());
    assert_eq!(requests.load(Ordering::SeqCst), 0);
    // Discovery, pricing and single-model lookup share one cold request.
    let (_, other, initial) = tokio::join!(
        catalog.enrich("synthetic", &mut rows, false, |model| model),
        catalog.model("other", "example/model", false),
        catalog.prices("synthetic", &["example/model"]),
    );
    assert_eq!(other.unwrap()["pricing"]["input"], 777.0);
    assert_eq!(initial.unwrap()["example/model"]["input"], 2.0);
    assert_eq!(requests.load(Ordering::SeqCst), 1);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[1], unknown);
    let model = &rows[0];
    assert_eq!(model["id"], "example/model");
    assert_eq!(model["name"], "Catalogue label");
    assert_eq!(model["status"], "preview");
    assert_eq!(model["release_date"], "2026-01-02");
    assert_eq!(model["context_length"], 65536);
    assert_eq!(model["max_output_tokens"], 4096);
    assert_eq!(
        model["pricing"],
        json!({"input":0.0,"output":6.0,"cached_input":0.125})
    );
    assert_eq!(model["modalities"]["input_file"], false);
    assert_eq!(model["modalities"]["input_image"], false);
    assert_eq!(model["modalities"]["output_audio"], true);
    assert_eq!(model["capabilities"]["reasoning"], false);
    assert_eq!(model["capabilities"]["tools"], true);
    assert_eq!(model["capabilities"]["structured_output"], true);
    assert_eq!(model["metadata_source"], "provider+models.dev");
    assert_eq!(model["service_capabilities"], json!(["chat"]));

    let alias = catalog
        .model("synthetic", "deployment/models/EXAMPLE/MODEL", false)
        .await
        .unwrap();
    assert_eq!(alias["pricing"]["input"], 2.0);
    assert_eq!(alias["metadata_source"], "models.dev");
    assert!(catalog.model("synthetic", "empty", false).await.is_none());
    assert!(
        catalog
            .model("absent", "example/model", false)
            .await
            .is_none()
    );
    let rates = catalog
        .prices(
            "synthetic",
            &["example/model", "EXAMPLE/MODEL", "other/model", "empty"],
        )
        .await
        .unwrap();
    assert_eq!(rates.len(), 2);
    assert_eq!(
        rates["example/model"],
        json!({"input":2.0,"output":6.0,"cached_input":0.125})
    );
    assert_eq!(rates["empty"], json!({}));
    assert_eq!(requests.load(Ordering::SeqCst), 1);

    // A user-triggered refresh really fetches again, even while the display cache is warm.
    assert_eq!(
        catalog
            .model("synthetic", "example/model", true)
            .await
            .unwrap()["pricing"]["input"],
        5.0
    );
    assert_eq!(requests.load(Ordering::SeqCst), 2);
    {
        let mut cache = catalog.cache.lock().await;
        cache.value.as_mut().unwrap().0 -= CACHE_TTL + Duration::from_secs(1);
    }
    let stale = catalog
        .model("synthetic", "example/model", false)
        .await
        .unwrap();
    assert_eq!(stale["pricing"]["input"], 5.0);
    // The same old catalogue must not be used by a durable refresh after outage or malformed JSON.
    assert!(
        catalog
            .prices("synthetic", &["example/model"])
            .await
            .is_err()
    );
    catalog.clear().await;
    assert!(
        catalog
            .model("synthetic", "example/model", false)
            .await
            .is_none()
    );
    assert_eq!(
        catalog
            .prices("synthetic", &["example/model"])
            .await
            .unwrap()["example/model"]["input"],
        5.0
    );
    assert_eq!(requests.load(Ordering::SeqCst), 6);
    server.abort();
}

#[tokio::test]
async fn an_abandoned_refresh_cannot_block_later_discovery() {
    use tokio::sync::Notify;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/api.json", listener.local_addr().unwrap());
    let started = Arc::new(Notify::new());
    let route = {
        let started = started.clone();
        let calls = Arc::new(AtomicUsize::new(0));
        get(move || {
            let (started, calls) = (started.clone(), calls.clone());
            async move {
                if calls.fetch_add(1, Ordering::SeqCst) < 2 {
                    started.notify_one();
                    std::future::pending::<()>().await;
                }
                axum::Json(json!({"synthetic":{"models":{"model":{"name":"Recovered"}}}}))
            }
        })
    };
    let server = tokio::spawn(async move {
        axum::serve(listener, Router::new().route("/api.json", route))
            .await
            .unwrap()
    });
    let catalog = Catalog::public(RESOURCES).for_test(&url);
    let recovered = tokio::time::timeout(Duration::from_secs(3), async {
        tokio::select! {
            _ = started.notified() => {}
            _ = catalog.model("synthetic", "model", true) => panic!("refresh did not block"),
        }
        #[cfg(galaris_server)]
        let stalled = crate::core::settings::TEST_CONTROL_TIMEOUT.scope(
            Some(Duration::from_millis(250)),
            catalog.model("synthetic", "model", false),
        ).await;
        #[cfg(not(galaris_server))]
        let stalled: Option<Value> = tokio::select! {
            _ = started.notified() => None,
            value = catalog.model("synthetic", "model", false) => panic!("refresh did not block: {value:?}"),
        };
        assert!(stalled.is_none());
        catalog.model("synthetic", "model", false).await.unwrap()
    })
    .await
    .unwrap();
    assert_eq!(recovered["name"], "Recovered");
    server.abort();
}

#[tokio::test]
async fn a_delayed_catalog_read_cannot_overwrite_nightly_or_explicit_refresh() {
    delayed_catalog_read(false).await;
    delayed_catalog_read(true).await;
}

async fn delayed_catalog_read(force: bool) {
    use tokio::sync::Notify;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/api.json", listener.local_addr().unwrap());
    let old_started = Arc::new(Notify::new());
    let release_old = Arc::new(Notify::new());
    let route = {
        let started = old_started.clone();
        let release = release_old.clone();
        let calls = Arc::new(AtomicUsize::new(0));
        get(move || {
            let (started, release, calls) = (started.clone(), release.clone(), calls.clone());
            async move {
                let call = calls.fetch_add(1, Ordering::SeqCst);
                if call == 0 {
                    started.notify_one();
                    release.notified().await;
                }
                axum::Json(
                    json!({"synthetic":{"models":{"model":{"cost":{"input":call + 1}}}}}),
                )
            }
        })
    };
    let server = tokio::spawn(async move {
        axum::serve(listener, Router::new().route("/api.json", route))
            .await
            .unwrap()
    });
    let catalog = Catalog::public(RESOURCES).for_test(&url);
    let delayed = async { catalog.model("synthetic", "model", false).await.unwrap() };
    let refresh = async {
        old_started.notified().await;
        let rate = if force {
            catalog.model("synthetic", "model", true).await.unwrap()["pricing"]["input"].clone()
        } else {
            catalog.clear().await;
            catalog.prices("synthetic", &["model"]).await.unwrap()["model"]["input"].clone()
        };
        release_old.notify_one();
        rate
    };
    let (old, new) = tokio::time::timeout(Duration::from_secs(3), async {
        tokio::join!(delayed, refresh)
    })
    .await
    .unwrap();
    assert_eq!(old["pricing"]["input"], 1.0);
    assert_eq!(new, 2.0);
    assert_eq!(
        catalog.prices("synthetic", &["model"]).await.unwrap()["model"]["input"],
        2.0
    );
    server.abort();
}

// Simulate the manager's format while exercising the real registry, cache and HTTP peer.
fn resource(id: &str, name: &str, kind: &str, source: &str) -> Value {
    json!({"id":id, "name":name, "resource_type":kind, "metadata_source":source})
}

const RESOURCES: Resources = Resources {
    fetch: |url| Box::pin(async move {
        crate::core::tls::install_default();
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        crate::core::http::remote_json::json_response(client.get(url))
            .await.ok_or_else(ApiError::internal)
    }),
    resource,
    directional: |input, output, attachment| {
        let contains = |items: &Value, name: &str| items.as_array().is_some_and(|values| {
            values.iter().any(|v| v.as_str().is_some_and(|s| s.eq_ignore_ascii_case(name)))
        });
        let file = contains(input, "pdf");
        json!({
            "input_file": file,
            "input_image": contains(input, "image") || (attachment && !file),
            "output_audio": contains(output, "audio"),
        })
    },
};
