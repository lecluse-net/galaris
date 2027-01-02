use crate::core::http::ApiError;
use url::Url;
use axum::http::StatusCode;
use serde_json::{Map, Value, json};
pub fn client() -> Result<reqwest::Client, ApiError> {
    use std::sync::OnceLock;
    static TRANSPORT: OnceLock<Result<reqwest::Client, reqwest::Error>> = OnceLock::new();
    TRANSPORT
        .get_or_init(|| {
            // The SQLx and HTTP transports use the same Rustls ring implementation.
            crate::core::tls::install_default();
            reqwest::Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .retry(reqwest::retry::never())
                .build()
        })
        .as_ref()
        .cloned()
        .map_err(|_| upstream("Provider transport is unavailable"))
}

pub fn upstream(detail: &'static str) -> ApiError {
    ApiError::new(StatusCode::BAD_GATEWAY, detail)
}

// Only catalogue pages use this deadline. The shared client also carries
// inference, speech and model downloads, which have separate lifetimes.
pub async fn catalog_json(request: reqwest::RequestBuilder) -> Result<Value, ApiError> {
    request_json(crate::core::http::control_request(request, 30)).await
}

pub async fn request_json(request: reqwest::RequestBuilder) -> Result<Value, ApiError> {
    let response = request
        .send()
        .await
        .map_err(|_| upstream("The provider request failed"))?;
    if !response.status().is_success() {
        let status = match response.status().as_u16() {
            401 => StatusCode::UNAUTHORIZED,
            403 => StatusCode::FORBIDDEN,
            429 => StatusCode::TOO_MANY_REQUESTS,
            _ => StatusCode::BAD_GATEWAY,
        };
        return Err(ApiError::new(status, "The provider rejected the request"));
    }
    read_json(response).await
}

pub async fn read_json(mut response: reqwest::Response) -> Result<Value, ApiError> {
    let mut buffer = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| upstream("The provider response was interrupted"))?
    {
        buffer
            .try_reserve(chunk.len())
            .map_err(|_| ApiError::internal())?;
        buffer.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&buffer).map_err(|_| upstream("The provider returned invalid JSON"))
}

pub fn bearer(
    mut request: reqwest::RequestBuilder,
    credential: Option<&str>,
) -> reqwest::RequestBuilder {
    if let Some(key) = credential {
        request = request.bearer_auth(key);
    }
    request
}

pub fn has_flag(modalities: &Value, flag: &str) -> bool {
    modalities[flag].as_bool() == Some(true)
}

pub fn list_contains(data: &Value, key: &str) -> bool {
    data.as_array().is_some_and(|items| {
        items
            .iter()
            .any(|v| v.as_str().is_some_and(|v| v.eq_ignore_ascii_case(key)))
    })
}

const INPUTS: &[&str] = &["text", "image", "file", "video", "audio"];
const OUTPUTS: &[&str] = &["text", "image", "file", "audio"];

pub fn directional(input: &Value, output: &Value, attachment: bool) -> Value {
    let mut result = Map::new();
    for (direction, modalities, names) in [("input", input, INPUTS), ("output", output, OUTPUTS)] {
        for &name in names {
            let yes = list_contains(modalities, name)
                || (name == "file" && list_contains(modalities, "pdf"))
                || (direction == "input"
                    && name == "image"
                    && attachment
                    && !["image", "file", "pdf"]
                        .iter()
                        .any(|name| list_contains(modalities, name)));
            result.insert(format!("{direction}_{name}"), Value::Bool(yes));
        }
    }
    Value::Object(result)
}

pub fn number(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .or_else(|| value.as_str().and_then(|value| value.parse::<f64>().ok()))
        .filter(|value| value.is_finite())
}

fn catalog_pricing(value: &Value) -> Value {
    let mut values = Map::new();
    for (raw, normalized, units) in [
        ("prompt", "input", 1_000_000.0),
        ("completion", "output", 1_000_000.0),
        ("input_cache_read", "cached_input", 1_000_000.0),
        ("input_cache_write", "cache_write", 1_000_000.0),
        ("request", "request", 1.0),
        ("image", "image", 1.0),
        ("audio", "audio", 1.0),
        ("web_search", "web_search", 1.0),
    ] {
        if let Some(price) =
            number(&value[raw]).filter(|price| *price >= 0.0 && (*price * units).is_finite())
        {
            values.insert(normalized.to_owned(), json!(price * units));
        }
    }
    if values.is_empty() {
        Value::Null
    } else {
        Value::Object(values)
    }
}

pub fn resource(id: &str, name: &str, kind: &str, source: &str) -> Value {
    json!({
        "id": id, "name": name, "resource_type": kind, "metadata_source": source,
        "description": null, "context_length": null, "pricing": null, "modalities": null,
        "known_modalities": [], "capabilities": null, "release_date": null,
        "status": null, "service_capabilities": [],
    })
}

pub fn add_capability(model: &mut Value, capability: &str) {
    let capabilities = model["service_capabilities"]
        .as_array_mut()
        .expect("normalized resource");
    if !capabilities.iter().any(|v| v == capability) {
        capabilities.push(json!(capability));
    }
}

pub fn model_from_wire(row: &Value, use_name: bool) -> Option<Value> {
    let id = row[if use_name { "name" } else { "id" }]
        .as_str()
        .filter(|id| !id.is_empty())?;
    let name = row["name"]
        .as_str()
        .or_else(|| row["display_name"].as_str())
        .unwrap_or(id);
    let mut model = resource(id, name, "model", "provider");
    model["description"] = row["description"]
        .as_str()
        .or_else(|| row["details"]["description"].as_str())
        .into();
    let context = [
        row["context_length"].as_i64(),
        row["top_provider"]["context_length"].as_i64(),
    ]
    .into_iter()
    .flatten()
    .filter(|n| *n > 0)
    .min();
    model["context_length"] = json!(context);
    model["pricing"] = catalog_pricing(&row["pricing"]);
    let inputs = &row["architecture"]["input_modalities"];
    let outputs = &row["architecture"]["output_modalities"];
    // A provider can include video-only models even in a filtered catalogue.
    if outputs.as_array().is_some_and(|values| {
        !values.is_empty()
            && values.iter().all(|value| {
                value
                    .as_str()
                    .is_some_and(|s| s.eq_ignore_ascii_case("video"))
            })
    }) {
        return None;
    }
    if [inputs, outputs]
        .into_iter()
        .any(|value| value.as_array().is_some_and(|items| !items.is_empty()))
    {
        model["modalities"] = directional(inputs, outputs, false);
        model["known_modalities"] =
            json!(model["modalities"].as_object()?.keys().collect::<Vec<_>>());
        for (marker, cap) in [
            ("decisions", "decision"),
            ("embeddings", "embedding"),
            ("image", "image_generation"),
            ("transcription", "transcription"),
            ("speech", "speech"),
            ("audio", "speech"),
            ("text", "chat"),
        ] {
            if list_contains(outputs, marker) {
                add_capability(&mut model, cap);
            }
        }
        if list_contains(inputs, "image") && list_contains(outputs, "text") {
            add_capability(&mut model, "vision");
        }
    }
    Some(model)
}

pub fn fill_capability(model: &mut Value, capability: &str) {
    let (input, output): (&[&str], &[&str]) = match capability {
        "vision" => (&["text", "image"], &["text"]),
        "embedding" | "decision" => (&["text"], &[]),
        "transcription" => (&["audio"], &["text"]),
        "speech" => (&["text"], &["audio"]),
        "audio_understanding" => (&["text", "audio"], &["text"]),
        "video_understanding" => (&["text", "video"], &["text"]),
        "sound_generation" | "music_generation" => (&["text"], &["audio"]),
        "image_generation" => (&["text"], &["image"]),
        "realtime_conversation" => (&["text", "audio"], &["text", "audio"]),
        _ => (&["text"], &["text"]),
    };
    // The HTTP response expands unknown fields to false. Only defaults
    // implied by the requested capability become known, and an explicit
    // refusal reported by the provider always wins.
    let defaults = directional(&json!(input), &json!(output), false);
    if model["modalities"].is_null() {
        model["modalities"] = defaults.clone();
    }
    for (field, enabled) in defaults.as_object().into_iter().flatten() {
        if enabled.as_bool() == Some(true) && !list_contains(&model["known_modalities"], field) {
            model["modalities"][field] = json!(true);
            if let Some(known) = model["known_modalities"].as_array_mut() {
                known.push(json!(field));
            }
        }
    }
    add_capability(model, capability);
}

pub fn append(base: &str, path: &str) -> String {
    format!("{}/{}", base.trim_end_matches('/'), path)
}

pub fn invalid(detail: impl Into<String>) -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, detail)
}

pub fn clean_url(input: &str) -> Result<String, ApiError> {
    let text = input.trim().trim_end_matches('/');
    let url = url::Url::parse(text).map_err(|_| invalid("Invalid provider URL"))?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || text.chars().count() > 500
    {
        return Err(invalid("Invalid provider URL"));
    }
    Ok(text.to_owned())
}

pub fn safe_endpoint(value: &str) -> Result<Url, ApiError> {
    let clean = clean_url(value)?;
    Url::parse(&clean).map_err(|_| invalid("Invalid provider URL"))
}
