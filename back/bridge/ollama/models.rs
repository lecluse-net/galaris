use reqwest::{Client, RequestBuilder};
use serde_json::{Value, json};

use super::endpoint::root;

pub(super) fn catalog_url(base: &str) -> String {
    format!("{}/api/tags", root(base))
}

pub(super) fn catalog(request: RequestBuilder) -> RequestBuilder {
    request.header("content-type", "application/json")
}

pub(super) fn models(mut data: Value, capability: &str) -> Option<Vec<Value>> {
    let Value::Array(rows) = data.get_mut("models")?.take() else { return None };
    Some(rows.into_iter().filter_map(|mut row| {
        let supports = |key: &str| {
            row["capabilities"].as_array().is_some_and(|items| {
                items.iter().any(|v| v.as_str().is_some_and(|s| s.eq_ignore_ascii_case(key)))
            })
        };
        let decision = supports("decision");
        if capability == "decision" {
            if !decision {
                return None;
            }
        } else if decision && !supports("completion") {
            return None;
        }
        let model = row.as_object_mut()?;
        model.insert("id".into(), model.get("name")?.clone());
        Some(row)
    }).collect())
}

pub(super) fn manage(client: &Client, base: &str, model: &str, pull: bool) -> RequestBuilder {
    let root = root(base);
    if pull {
        client.post(format!("{root}/api/pull")).json(&json!({"name":model,"stream":false}))
    } else {
        client.delete(format!("{root}/api/delete")).json(&json!({"name":model}))
    }
}
