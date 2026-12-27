use super::*;
use axum::{
    Json, Router,
    extract::Query,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Redirect},
    routing::get,
};
use std::collections::HashMap;

fn plan(url: String, query: &str) -> Plan {
    Plan {
        endpoint: url,
        query: query.into(),
        language: "fr".into(),
        locale: "en".into(),
        timeout: Duration::from_secs(3),
    }
}

#[tokio::test]
async fn search_web_local_engine_preserves_queries_limits_coverage_and_redacts_errors() {
    async fn search(
        Query(params): Query<HashMap<String, String>>,
        headers: HeaderMap,
    ) -> axum::response::Response {
        assert_eq!(params.len(), 3);
        assert_eq!(params["format"], "json");
        assert_eq!(params["language"], "fr");
        assert_eq!(headers["user-agent"], USER_AGENT);
        assert!(!headers.contains_key("authorization"));
        match params["q"].as_str(){
            "a & été + ?"=>Json(json!({
                "unresponsive_engines":[["engine","synthetic failure"]],
                "results":[{"title":"Synthetic","url":"https://example.test/1","content":"Excerpt","engine":"First"},
                    {"url":"two"},{"url":"three"},{"url":"four"},{"url":"five"},{"url":"six"},null,{"url":" "}]
            })).into_response(),
            "private"=> (StatusCode::TOO_MANY_REQUESTS,"sensitive echoed body").into_response(),
            "redirect"=>Redirect::temporary("/do-not-follow").into_response(),
            "invalid"=>Json(json!({"results":[],"unresponsive_engines":false})).into_response(),
            "large"=>Json(json!({"results":[{"url":"large", "content":"x".repeat(2*1024*1024+1)}]})).into_response(),
            "empty"=>Json(json!({"results":[]})).into_response(),
            "degraded"=>Json(json!({"results":[null]})).into_response(),
            _=>panic!("unexpected search"),
        }
    }
    crate::core::tls::install_default();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/search", listener.local_addr().unwrap());
    let app = Router::new().route("/search", get(search));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let result = plan(endpoint.clone(), "a & été + ?").outcome().await.unwrap();
    let text = result.as_str().unwrap();
    assert!(text.starts_with("Partial results: 1 unavailable engine(s), 2 unusable"));
    assert!(text.contains(
        "1. Synthetic\n   URL: https://example.test/1\n   Source: First\n   Summary: Excerpt..."
    ));
    assert!(text.contains("5. five") && text.contains("6. six"));
    let large = plan(endpoint.clone(), "large").outcome().await.unwrap();
    assert!(large.as_str().unwrap().len() > 2 * 1024 * 1024);
    for (query, expected) in [
        ("empty", "No results found."),
        ("private", "Search failed: the service returned HTTP 429."),
        ("redirect", "Search failed: the service returned HTTP 307."),
        (
            "invalid",
            "Search failed: the service did not provide a usable response.",
        ),
    ] {
        let outcome = plan(endpoint.clone(), query).outcome().await;
        assert_eq!(outcome.is_ok(), query == "empty");
        assert_eq!(outcome.unwrap_or_else(|error| error), expected);
    }
    let mut degraded = plan(endpoint, "degraded");
    degraded.locale = "fr".into();
    assert!(
        degraded
            .outcome()
            .await
            .unwrap_err()
            .as_str()
            .unwrap()
            .starts_with("Recherche dégradée")
    );
    server.abort();
    let _ = server.await;
}
