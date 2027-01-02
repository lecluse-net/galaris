use super::PROVIDER;
use reqwest::{Client, Method};
use serde_json::{Value, json};

#[test]
fn ollama_preserves_proxy_prefix_for_native_and_versioned_operations() {
    galaris_core_tls::install_default();
    let client = Client::new();
    let root = "http://localhost:11434/proxy";
    for suffix in ["", "/", "/v1", "/v1/"] {
        let base = format!("{root}{suffix}");
        assert_eq!(super::endpoint::root(&base), root);
        assert_eq!((super::TRANSPORT.embedding_base)(&base), format!("{root}/v1"));
        assert_eq!((PROVIDER.catalog_url)(&base), format!("{root}/api/tags"));
        for (pull, method, operation, body) in [
            (true, Method::POST, "pull", json!({"name":"fixture","stream":false})),
            (false, Method::DELETE, "delete", json!({"name":"fixture"})),
        ] {
            let request = (PROVIDER.manage)(&client, &base, "fixture", pull).build().unwrap();
            assert_eq!(request.method(), method);
            assert_eq!(request.url().as_str(), format!("{root}/api/{operation}"));
            let bytes = request.body().unwrap().as_bytes().unwrap();
            assert_eq!(serde_json::from_slice::<Value>(bytes).unwrap(), body);
        }
    }
}

#[test]
fn ollama_catalog_preserves_legacy_and_dual_capability_models() {
    let catalog = json!({"models":[
        {"name":"legacy"},
        {"name":"classifier","capabilities":["decision"]},
        {"name":"both","capabilities":["Decision","completion"]}
    ]});
    let ids = |capability| (PROVIDER.models)(catalog.clone(), capability).unwrap()
        .into_iter().map(|row| row["id"].clone()).collect::<Vec<_>>();
    assert_eq!(ids("decision"), ["classifier", "both"]);
    assert_eq!(ids("chat"), ["legacy", "both"]);
    assert!((PROVIDER.models)(json!({"models":null}), "chat").is_none());
}
