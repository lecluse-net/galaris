//! One immutable projection of the public catalogue. Keep compact metadata
//! for each model, not the provider response tree and its unused fields.
use super::{ApiError, Map, StatusCode, Value};

const MAX_BYTES: usize = 16 * 1024 * 1024;
const MAX_MODELS: usize = 32_768;

pub(super) struct Registry {
    providers: Box<[Provider]>,
    pub(super) retain: bool,
}

pub(super) struct Provider {
    key: Box<str>,
    models: Box<[Model]>,
}

struct Model {
    key: Box<str>,
    fields: Box<[u8]>,
}

fn invalid() -> ApiError {
    ApiError::new(StatusCode::BAD_GATEWAY, "Invalid models.dev catalog")
}

impl Registry {
    pub(super) fn project(value: Value) -> Result<Self, ApiError> {
        Self::bounded(value, MAX_MODELS, MAX_BYTES)
    }

    fn bounded(value: Value, max_models: usize, max_bytes: usize) -> Result<Self, ApiError> {
        let Value::Object(source) = value else {
            return Err(invalid());
        };
        let mut providers = Vec::new();
        let mut count = 0usize;
        // Boxed slices have no spare capacity. Allow additional space per
        // allocation for bookkeeping, including the shared root and keys.
        let mut bytes = size_of::<Self>() + 1024;
        for (key, mut provider) in source {
            let Some(Value::Object(rows)) = provider.get_mut("models").map(Value::take) else {
                continue;
            };
            let mut models = Vec::new();
            for (id, model) in rows {
                let Value::Object(mut fields) = model else {
                    continue;
                };
                let fields: Box<[u8]> = if fields.is_empty() {
                    // An empty model has no display metadata but is still a
                    // known exact identifier for the pricing endpoint.
                    Box::default()
                } else {
                    fields.retain(|name, _| {
                        matches!(
                            name.as_str(),
                            "name"
                                | "limit"
                                | "release_date"
                                | "status"
                                | "cost"
                                | "modalities"
                                | "attachment"
                                | "reasoning"
                                | "tool_call"
                                | "temperature"
                                | "structured_output"
                                | "open_weights"
                        )
                    });
                    serde_json::to_vec(&fields)
                        .map_err(|_| invalid())?
                        .into_boxed_slice()
                };
                bytes = bytes
                    .saturating_add(size_of::<Model>() + 64)
                    .saturating_add(id.len())
                    .saturating_add(fields.len());
                models.push(Model {
                    key: id.into(),
                    fields,
                });
            }
            if !models.is_empty() {
                count = count.saturating_add(models.len());
                bytes = bytes
                    .saturating_add(size_of::<Provider>() + 64)
                    .saturating_add(key.len());
                models.sort_unstable_by(|a, b| a.key.cmp(&b.key));
                providers.push(Provider {
                    key: key.into(),
                    models: models.into_boxed_slice(),
                });
            }
        }
        // A 200 response may still be an error envelope. Never turn it
        // into a cached empty catalogue or a successful pricing refresh.
        if providers.is_empty() {
            return Err(invalid());
        }
        providers.sort_unstable_by(|a, b| a.key.cmp(&b.key));
        Ok(Self {
            providers: providers.into_boxed_slice(),
            retain: count <= max_models && bytes <= max_bytes,
        })
    }

    pub(super) fn provider(&self, name: &str) -> Option<&Provider> {
        let i = self
            .providers
            .binary_search_by(|row| row.key.as_ref().cmp(name))
            .ok()?;
        Some(&self.providers[i])
    }
}

#[cfg(test)]
#[test]
fn oversized_catalogues_remain_usable_without_retaining_keys_or_nested_metadata() {
    use serde_json::json;
    assert!(Registry::project(json!({})).is_err());
    let rows = json!({"provider":{"models":{
        "first":{"name":"One"},
        "second":{"name":"Two","cost":{"input":"0.5"}}
    }}});
    assert!(Registry::bounded(rows.clone(), 2, 2048).unwrap().retain);
    let mut long_key = rows.clone();
    long_key["provider"]["models"]["x".repeat(2048)] = json!({});
    let mut nested = rows.clone();
    nested["provider"]["models"]["second"]["cost"]["input"] = json!("1".repeat(2048));
    for (input, limit) in [(rows, 1), (long_key, 3), (nested, 2)] {
        let registry = Registry::bounded(input, limit, 2048).unwrap();
        assert!(!registry.retain);
        assert_eq!(
            registry
                .provider("provider")
                .unwrap()
                .model("first")
                .unwrap()["name"],
            "One"
        );
    }
}

impl Provider {
    fn exact(&self, id: &str) -> Option<&Model> {
        let i = self
            .models
            .binary_search_by(|row| row.key.as_ref().cmp(id))
            .ok()?;
        Some(&self.models[i])
    }

    pub(super) fn prices(&self, id: &str) -> Option<Value> {
        let model = self.exact(id)?;
        let fields: Map<String, Value> = if model.fields.is_empty() {
            Map::new()
        } else {
            serde_json::from_slice(&model.fields).ok()?
        };
        Some(Value::Object(super::pricing(fields.get("cost"))))
    }

    pub(super) fn model(&self, id: &str) -> Option<Map<String, Value>> {
        let candidates = [
            Some(id),
            id.rsplit_once("/models/").map(|(_, rest)| rest),
            id.rsplit_once('/').map(|(_, rest)| rest),
        ];
        let mut names = candidates.into_iter().flatten().filter(|id| !id.is_empty());
        let model = names
            .clone()
            .find_map(|name| self.exact(name))
            .or_else(|| {
                names.find_map(|name| {
                    self.models
                        .iter()
                        .find(|row| row.key.eq_ignore_ascii_case(name))
                })
            })?;
        if model.fields.is_empty() {
            return None;
        }
        serde_json::from_slice(&model.fields).ok()
    }
}
