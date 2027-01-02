use std::{collections::BTreeSet, time::Duration};

use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use futures_util::future::BoxFuture;
use serde_json::{Value, json};

use super::resources::{self, client, number, request_json, resource, upstream};
use crate::core::http::{ApiError, AppState};

pub type AccountCall =
    for<'a> fn(&'a AppState, i32, Option<i32>) -> BoxFuture<'a, Result<Value, ApiError>>;
pub struct Account {
    pub models:
        for<'a> fn(&'a AppState, i32, Option<i32>) -> BoxFuture<'a, Result<Vec<Value>, ApiError>>,
    pub quota: AccountCall,
    pub missing: &'static str,
}

pub type Quota =
    for<'a> fn(&'a str, Option<&'a str>, Option<&'a str>) -> BoxFuture<'a, Result<Value, ApiError>>;

pub struct CatalogRequest<'a> {
    pub base: &'a str,
    pub configuration: &'a Value,
    pub key: Option<&'a str>,
    pub capability: &'a str,
    pub refresh: bool,
    pub probe: bool,
}

#[async_trait::async_trait]
pub trait Catalog: Sync + Send {
    fn query(&self, _: &str) -> (&'static str, Option<(&'static str, &'static str)>, bool) {
        ("models", None, false)
    }

    fn authenticate(
        &self,
        request: reqwest::RequestBuilder,
        key: Option<&str>,
    ) -> reqwest::RequestBuilder {
        resources::bearer(request, key)
    }

    fn accepts(&self, _: &Value, _: &str) -> Option<bool> {
        None
    }

    fn supplement(&self, _: &mut Vec<Value>, _: &str) {}

    async fn discover(&self, _: CatalogRequest<'_>) -> Result<Option<Vec<Value>>, ApiError> {
        Ok(None)
    }

    async fn metadata(&self, _: &str, _: Option<&str>, _: &str) -> Result<Option<Value>, ApiError> {
        Ok(None)
    }
}

pub struct Standard;
impl Catalog for Standard {}

pub fn array(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

pub fn texts(value: &Value) -> String {
    array(value)
        .iter()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>()
        .join(", ")
}

pub fn present(value: &Value) -> Option<&str> {
    value
        .as_str()
        .map(str::trim)
        .filter(|text| !text.is_empty())
}

pub fn voice(id: &str, name: &str, description: String, source: &str) -> Value {
    let mut model = resource(&format!("voice:{id}"), name, "voice", source);
    if !description.is_empty() {
        model["description"] = json!(description);
    }
    model
}

// One cache per fixed public endpoint. Region-specific and authenticated
// responses never enter these slots. A refresh also invalidates a prior hit
// if downloading the new catalogue fails or it exceeds the retention limit.
pub struct PublicVoices(
    tokio::sync::Mutex<Option<(std::time::Instant, std::sync::Arc<[String]>)>>,
);

impl PublicVoices {
    pub const fn new() -> Self {
        Self(tokio::sync::Mutex::const_new(None))
    }

    pub async fn names(
        &self,
        url: &str,
        refresh: bool,
        parse: fn(&str) -> BTreeSet<&str>,
    ) -> Result<std::sync::Arc<[String]>, ApiError> {
        let requested = std::time::Instant::now();
        let mut cache = self.0.lock().await;
        if let Some((at, names)) = cache.as_ref()
            && at.elapsed() < Duration::from_secs(6 * 3600)
            && (!refresh || *at >= requested)
        {
            return Ok(names.clone());
        }
        *cache = None;
        let html = public_voice_page(url).await?;
        let names = parse(&html);
        let names: std::sync::Arc<[String]> = names.into_iter().map(str::to_owned).collect();
        let bytes = names
            .iter()
            .fold(std::mem::size_of_val(names.as_ref()), |sum, name| {
                sum.saturating_add(name.capacity())
            });
        if !names.is_empty() && names.len() <= 8_192 && bytes <= 512 * 1024 {
            *cache = Some((std::time::Instant::now(), names.clone()));
        }
        Ok(names)
    }
}

async fn public_voice_page(url: &str) -> Result<String, ApiError> {
    let request = client()?.get(url).header("Accept", "text/html");
    let mut response = crate::core::http::control_request(request, 30)
        .send()
        .await
        .map_err(|_| upstream("The public voice catalog is unavailable"))?;
    if !response.status().is_success() {
        return Err(upstream("The public voice catalog is unavailable"));
    }
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| upstream("The public voice catalog is unavailable"))?
    {
        body.try_reserve(chunk.len())
            .map_err(|_| ApiError::internal())?;
        body.extend_from_slice(&chunk);
    }
    String::from_utf8(body).map_err(|_| upstream("Invalid public voice catalog"))
}

pub async fn quota_payload(
    base: &str,
    path: &str,
    key: Option<&str>,
    header: Option<&str>,
) -> Result<Value, ApiError> {
    let key = key.ok_or_else(|| {
        ApiError::new(
            StatusCode::UNAUTHORIZED,
            "Provider quota requires a credential",
        )
    })?;
    let request = crate::core::http::control_request(client()?.get(format!("{base}/{path}")), 20);
    request_json(if let Some(header) = header {
        request.header(header, key)
    } else {
        request.bearer_auth(key)
    })
    .await
}

pub fn unsigned(value: &Value) -> Option<f64> {
    number(value).filter(|n| *n >= 0.0)
}

pub fn reset(value: &Value) -> Option<DateTime<Utc>> {
    if let Some(stamp) = value.as_str() {
        return DateTime::parse_from_rfc3339(stamp).ok().map(|t| t.to_utc());
    }
    value
        .as_i64()
        .filter(|n| *n > 0)
        .and_then(|stamp| DateTime::from_timestamp(stamp, 0))
}

pub fn amount(
    name: &str,
    unit: &str,
    used: Option<f64>,
    limit: Option<f64>,
    remaining: Option<f64>,
    at: Option<DateTime<Utc>>,
) -> Option<Value> {
    if used.is_none() && remaining.is_none() {
        return None;
    }
    let remaining = remaining.or_else(|| limit.zip(used).map(|(l, u)| l - u));
    let percent = used
        .zip(limit)
        .filter(|(_, l)| *l > 0.0)
        .map(|(u, l)| u / l * 100.0)
        .filter(|n| n.is_finite());
    Some(
        json!({"name":name,"unit":unit,"used":used,"limit":limit,"remaining":remaining,
        "used_percent":percent,"resets_at":at,"window_seconds":null}),
    )
}
