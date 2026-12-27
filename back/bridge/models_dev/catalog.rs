use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Weak},
    time::{Duration, Instant},
};

use axum::http::StatusCode;
use serde_json::{Map, Value, json};
use tokio::sync::{Mutex, OnceCell};

use crate::app::llm::provider_resources::{client, directional, number, request_json, resource};
use crate::core::http::ApiError;

mod registry;
use registry::Registry;

const URL: &str = "https://models.dev/api.json";
const CACHE_TTL: Duration = Duration::from_secs(3600);
pub(crate) static CATALOG: Catalog<'static> = Catalog::new(URL);

type PriceCatalog = BTreeMap<String, Value>;

pub(crate) struct Catalog<'a> {
    url: &'a str,
    cache: Mutex<Cache>,
}

struct Cache {
    loading: Weak<Refresh>,
    value: Option<(Instant, Arc<Registry>)>,
}

struct Refresh {
    forced: bool,
    result: OnceCell<Arc<Registry>>,
}

impl<'a> Catalog<'a> {
    const fn new(url: &'a str) -> Self {
        Self {
            url,
            cache: Mutex::const_new(Cache {
                loading: Weak::new(),
                value: None,
            }),
        }
    }

    #[cfg(test)]
    pub(crate) fn for_test(url: &'a str) -> Self {
        Self::new(url)
    }

    pub(crate) async fn clear(&self) {
        let mut cache = self.cache.lock().await;
        cache.loading = Weak::new();
        cache.value = None;
    }

    async fn registry(&self, force: bool, strict: bool) -> Result<Option<Arc<Registry>>, ApiError> {
        let loading = {
            let mut cache = self.cache.lock().await;
            if let Some((loaded, value)) = &cache.value
                && !force
                && loaded.elapsed() < CACHE_TTL
            {
                return Ok(Some(value.clone()));
            }
            // Only active callers own the load. Dropping the last waiter
            // cannot leave an abandoned fetch or an oversized result here.
            cache.loading
                .upgrade()
                .filter(|refresh| !force || refresh.forced)
                .unwrap_or_else(|| {
                    let slot = Arc::new(Refresh {
                        forced: force,
                        result: OnceCell::new(),
                    });
                    cache.loading = Arc::downgrade(&slot);
                    slot
                })
        };
        let fetched = loading.result
            .get_or_try_init(|| async {
                let request = crate::core::http::control_request(client()?.get(self.url), 20);
                Registry::project(request_json(request).await?).map(Arc::new)
            })
            .await;
        let mut cache = self.cache.lock().await;
        // A nightly clear or explicit refresh detaches older reads. A failed
        // initializer leaves any remaining waiter free to retry and publish.
        if let Ok(value) = fetched.as_ref()
            && cache.loading.ptr_eq(&Arc::downgrade(&loading))
        {
            cache.loading = Weak::new();
            cache.value = value.retain.then(|| (Instant::now(), Arc::clone(value)));
        }
        match fetched {
            Ok(value) => Ok(Some(value.clone())),
            // Stale data is useful for display only. Do not write old rates as current.
            Err(error) if strict => Err(error),
            Err(_) => Ok(cache.value.as_ref().map(|(_, value)| value.clone())),
        }
    }

    async fn model(&self, provider: &str, id: &str, force: bool) -> Option<Value> {
        let registry = self.registry(force, false).await.ok()??;
        let raw = registry.provider(provider)?.model(id)?;
        Some(normalize(id, &raw))
    }

    pub(crate) async fn enrich(
        &self,
        provider: &str,
        rows: &mut [Value],
        force: bool,
        catalog_model_id: fn(&str) -> &str,
    ) {
        if rows.is_empty() {
            return;
        }
        let Ok(Some(registry)) = self.registry(force, false).await else {
            return;
        };
        let Some(provider) = registry.provider(provider) else { return };
        for row in rows {
            let Some(id) = row["id"].as_str() else {
                continue;
            };
            if let Some(raw) = provider.model(catalog_model_id(id)) {
                let metadata = normalize(id, &raw);
                merge(row, &metadata);
            }
        }
    }

    pub(crate) async fn prices(
        &self,
        provider: &str,
        ids: &[&str],
    ) -> Result<PriceCatalog, ApiError> {
        if ids.is_empty() {
            return Ok(PriceCatalog::new());
        }
        let Some(registry) = self.registry(false, true).await? else {
            return Ok(PriceCatalog::new());
        };
        let Some(provider) = registry.provider(provider) else {
            return Ok(PriceCatalog::new());
        };
        Ok(ids
            .iter()
            .filter_map(|&id| Some((id.to_owned(), provider.prices(id)?)))
            .collect())
    }
}

fn pricing(cost: Option<&Value>) -> Map<String, Value> {
    let mut prices = Map::new();
    let Some(cost) = cost else { return prices };
    for (from, to) in [
        ("input", "input"),
        ("cache_read", "cached_input"),
        ("cache_write", "cache_write"),
        ("output", "output"),
    ] {
        let value = &cost[from];
        if let Some(value) = value
            .as_str()
            .and_then(|text| text.trim().parse::<f64>().ok())
            .or_else(|| number(value))
            .filter(|rate| rate.is_finite() && *rate >= 0.0)
        {
            prices.insert(to.to_owned(), json!(value));
        }
    }
    prices
}

fn present(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(v) => *v,
        Value::Number(v) => v.as_f64() != Some(0.0),
        Value::String(v) => !v.is_empty(),
        Value::Array(v) => !v.is_empty(),
        Value::Object(v) => !v.is_empty(),
    }
}

fn normalize(id: &str, raw: &Map<String, Value>) -> Value {
    let get = |name| raw.get(name).unwrap_or(&Value::Null);
    let label = |name| get(name).as_str().filter(|value| !value.is_empty());
    let mut result = resource(id, label("name").unwrap_or(id), "model", "models.dev");
    let limit = get("limit");
    let context = &limit["context"];
    result["context_length"] = json!(context.as_u64().filter(|n| *n > 0).or_else(|| {
        context
            .as_f64()
            .filter(|n| *n > 0.0 && *n < (u64::MAX as f64))
            .map(|n| n as u64)
    }));
    result["max_output_tokens"] = json!(limit["output"].as_u64().filter(|n| *n > 0));
    result["release_date"] = json!(label("release_date"));
    result["status"] = json!(label("status"));
    let prices = pricing(raw.get("cost"));
    if !prices.is_empty() {
        result["pricing"] = Value::Object(prices);
    }
    let input = &get("modalities")["input"];
    let output = &get("modalities")["output"];
    let attachment = get("attachment");
    if input.as_array().is_some_and(|values| !values.is_empty())
        || output.as_array().is_some_and(|values| !values.is_empty())
        || !attachment.is_null()
    {
        result["modalities"] = directional(input, output, present(attachment));
        result["known_modalities"] = json!(
            result["modalities"]
                .as_object()
                .into_iter()
                .flat_map(Map::keys)
                .collect::<Vec<_>>()
        );
    }
    result["capabilities"] = json!({
        "reasoning":present(get("reasoning")),"tools":present(get("tool_call")),
        "attachments":present(attachment),"temperature":present(get("temperature")),
        "structured_output":present(get("structured_output")),"open_weights":present(get("open_weights")),
    });
    result
}

pub(crate) async fn model(provider: &str, id: &str, force: bool) -> Option<Value> {
    CATALOG.model(provider, id, force).await
}

fn merge(row: &mut Value, metadata: &Value) {
    for name in ["pricing", "capabilities"] {
        let Some(extra) = metadata[name].as_object() else {
            continue;
        };
        if let Some(current) = row[name].as_object_mut() {
            for (key, value) in extra {
                current
                    .entry(key.to_owned())
                    .or_insert_with(|| value.clone());
            }
        } else {
            row[name] = metadata[name].clone();
        }
    }
    if let Some(extra) = metadata["modalities"].as_object() {
        let mut current = row["modalities"].as_object().cloned().unwrap_or_default();
        let mut known: BTreeSet<String> = row["known_modalities"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|value| value.as_str().map(str::to_owned))
            .collect();
        for (key, value) in extra {
            // Some live adapters fill unknown fields for the public view but mark
            // only actual declarations as known. Do not confuse these with refusals.
            if known.insert(key.clone()) || !current.contains_key(key) {
                current.insert(key.clone(), value.clone());
            }
        }
        row["modalities"] = Value::Object(current);
        row["known_modalities"] = json!(known);
    }
    for name in [
        "name",
        "description",
        "context_length",
        "max_output_tokens",
        "release_date",
        "status",
    ] {
        if !present(&row[name]) {
            row[name] = metadata[name].clone();
        }
    }
    row["metadata_source"] = if row["metadata_source"]
        .as_str()
        .is_some_and(|source| !source.is_empty() && source != "models.dev")
    {
        json!("provider+models.dev")
    } else {
        metadata["metadata_source"].clone()
    };
}

#[cfg(test)]
mod tests {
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
        let catalog = Catalog::new(&url);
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
        let catalog = Catalog::new(&url);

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
        let catalog = Catalog::new(&url);
        let recovered = tokio::time::timeout(Duration::from_secs(3), async {
            tokio::select! {
                _ = started.notified() => {}
                _ = catalog.model("synthetic", "model", true) => panic!("refresh did not block"),
            }
            let stalled = crate::core::settings::TEST_CONTROL_TIMEOUT.scope(
                Some(Duration::from_millis(250)),
                catalog.model("synthetic", "model", false),
            ).await;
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
        let catalog = Catalog::new(&url);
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
}
