use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Weak},
    time::{Duration, Instant},
};

use axum::http::StatusCode;
use serde_json::{Map, Value, json};
use tokio::sync::{Mutex, OnceCell};

use crate::core::http::ApiError;

mod registry;
use registry::Registry;

const URL: &str = "https://models.dev/api.json";
const CACHE_TTL: Duration = Duration::from_secs(3600);

type Fetch = for<'a> fn(&'a str) -> std::pin::Pin<Box<dyn Future<Output = Result<Value, ApiError>> + Send + 'a>>;

/// The manager supplies its HTTP transport and normalized resource format.
#[derive(Clone, Copy)]
pub struct Resources {
    pub fetch: Fetch,
    pub resource: fn(&str, &str, &str, &str) -> Value,
    pub directional: fn(&Value, &Value, bool) -> Value,
}

type PriceCatalog = BTreeMap<String, Value>;

pub struct Catalog<'a> {
    url: &'a str,
    resources: Resources,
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
    pub const fn public(resources: Resources) -> Catalog<'static> {
        Catalog::new(URL, resources)
    }

    const fn new(url: &'a str, resources: Resources) -> Self {
        Self {
            url,
            resources,
            cache: Mutex::const_new(Cache {
                loading: Weak::new(),
                value: None,
            }),
        }
    }

    #[cfg(test)]
    pub(crate) fn for_test<'b>(&self, url: &'b str) -> Catalog<'b> {
        Catalog::new(url, self.resources)
    }

    pub async fn clear(&self) {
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
                let data = (self.resources.fetch)(self.url).await?;
                Registry::project(data).map(Arc::new)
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

    pub async fn model(&self, provider: &str, id: &str, force: bool) -> Option<Value> {
        let registry = self.registry(force, false).await.ok()??;
        let raw = registry.provider(provider)?.model(id)?;
        Some(normalize(self.resources, id, &raw))
    }

    pub async fn enrich(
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
                let metadata = normalize(self.resources, id, &raw);
                merge(row, &metadata);
            }
        }
    }

    pub async fn prices(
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
            .or_else(|| value.as_f64())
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

fn normalize(resources: Resources, id: &str, raw: &Map<String, Value>) -> Value {
    let get = |name| raw.get(name).unwrap_or(&Value::Null);
    let label = |name| get(name).as_str().filter(|value| !value.is_empty());
    let mut result = (resources.resource)(id, label("name").unwrap_or(id), "model", "models.dev");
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
        result["modalities"] = (resources.directional)(input, output, present(attachment));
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
#[path = "tests/catalog/mod.rs"]
mod tests;
