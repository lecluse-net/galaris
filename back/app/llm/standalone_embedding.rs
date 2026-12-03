//! Internal query embedding for the installed OpenRouter vector profile.
//!
//! The governed read owns authorization and idempotence. The historical
//! configured embedding behind that read does not create an inference call,
//! and this adapter is not the public profile embedding gateway.

use std::{fmt, time::Duration};

use galaris_database::{Row, Settings, query as sql, query_scalar};
use reqwest::{Client, Url, header, redirect::Policy};
use serde_json::{Value, json};

use crate::{
    dbadmin::{CURRENT_PARAM, parse_profile_id},
    embedding_identity::{identity, python_space},
};

const MODEL: &str = "qwen/qwen3-embedding-4b";
const DEADLINE: Duration = Duration::from_secs(5);
const MAX_RESPONSE: usize = 2_000_000;
const MAX_DIMENSIONS: usize = 16_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    InvalidQuery,
    Configuration,
    Unsupported,
    Credential,
    Rejected(u16),
    Ambiguous,
    InvalidResponse,
}

impl fmt::Display for Error {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidQuery => out.write_str("Invalid embedding query."),
            Self::Configuration => out.write_str("Unable to read the embedding configuration."),
            Self::Unsupported => out.write_str("The selected embedding route is not supported."),
            Self::Credential => {
                out.write_str("The selected embedding provider has no usable credential.")
            }
            Self::Rejected(code) => write!(out, "The embedding provider returned HTTP {code}."),
            Self::Ambiguous => out.write_str("The embedding submission has no confirmed receipt."),
            Self::InvalidResponse => {
                out.write_str("The embedding provider returned an invalid vector.")
            }
        }
    }
}

impl std::error::Error for Error {}

struct Model {
    key: String,
    endpoint: Url,
    // Not returned or logged, including during failed decryption.
    encrypted_key: String,
}

fn endpoint(base: &str) -> Option<Url> {
    let url = Url::parse(base).ok()?;
    if !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.path().trim_end_matches('/') != "/api/v1"
    {
        return None;
    }
    let official =
        url.scheme() == "https" && url.host_str() == Some("openrouter.ai") && url.port().is_none();
    let local = url.scheme() == "http" && matches!(url.host_str(), Some("127.0.0.1" | "[::1]"));
    (official || local)
        .then(|| url.join("/api/v1/embeddings").ok())
        .flatten()
}

async fn selected(settings: &Settings) -> Result<Option<Model>, Error> {
    let mut db = settings
        .connect_read_only("galaris-embedding-query")
        .await
        .map_err(|_| Error::Configuration)?;
    let raw: Option<Option<String>> = query_scalar("SELECT value FROM public.params WHERE name=$1")
        .bind(CURRENT_PARAM)
        .fetch_optional(&mut db)
        .await
        .map_err(|_| Error::Configuration)?;
    let Some(profile) = raw.flatten().as_deref().and_then(parse_profile_id) else {
        return Ok(None);
    };
    let config = sql(
        "SELECT provider.id AS provider_id, provider.catalog_code, provider.provider_type,
                provider.base_url, provider.api_key, model.code, model.llm_name,
                (provider.catalog_code='openrouter' AND provider.provider_type='openai_compatible'
                 AND provider.user_id IS NULL AND provider.oauth_credentials IS NULL
                 AND provider.configuration='{}'::jsonb AND NOT model.is_subscription
                 AND model.resource_type='model' AND model.primary_capability='embedding'
                 AND model.service_capabilities @> '[\"embedding\"]'::jsonb AND model.input_text) AS qualified
           FROM public.llm_profiles profile
           JOIN public.llms model ON model.id=profile.vector_llm_id AND model.deleted_at IS NULL
           JOIN public.llm_providers provider ON provider.id=model.llm_provider_id
               AND provider.deleted_at IS NULL AND provider.is_active
          WHERE profile.id=$1",
    ).bind(profile).fetch_optional(&mut db).await.map_err(|_| Error::Configuration)?;
    let Some(config) = config else {
        return Ok(None);
    };
    let read = |_| Error::Configuration;
    let name: &str = config.try_get("llm_name").map_err(read)?;
    let Some((base, key)) = identity(
        config.try_get("provider_id").map_err(read)?,
        config.try_get("provider_type").map_err(read)?,
        config.try_get("base_url").map_err(read)?,
        config.try_get("catalog_code").map_err(read)?,
        config.try_get("code").map_err(read)?,
        name,
    ) else {
        return Ok(None);
    };
    if name != MODEL
        || !config
            .try_get::<Option<bool>, _>("qualified")
            .map_err(read)?
            .unwrap_or(false)
    {
        return Err(Error::Unsupported);
    }
    let endpoint = endpoint(&base).ok_or(Error::Unsupported)?;
    let encrypted_key = config
        .try_get::<Option<String>, _>("api_key")
        .map_err(read)?
        .filter(|value| !value.is_empty())
        .ok_or(Error::Credential)?;
    Ok(Some(Model {
        key,
        endpoint,
        encrypted_key,
    }))
}

fn vector(response: &Value) -> Result<Vec<f32>, Error> {
    // Match the single-input canonical JSON decoder. The bootstrap transport
    // calls no alternate provider if this response has no usable vector.
    let values = if let Some(items) = response["data"].as_array() {
        let [item] = items.as_slice() else {
            return Err(Error::InvalidResponse);
        };
        if let Some(index) = item.get("index")
            && !index.as_i64().is_some_and(|index| index == 0)
            && !index
                .as_str()
                .is_some_and(|index| index.trim_matches(python_space).parse::<i64>() == Ok(0))
            && index != &Value::Bool(false)
        {
            return Err(Error::InvalidResponse);
        }
        item["embedding"].as_array()
    } else {
        response["embedding"].as_array()
    }
    .filter(|values| (1..=MAX_DIMENSIONS).contains(&values.len()))
    .ok_or(Error::InvalidResponse)?;
    values
        .iter()
        .map(|value| {
            let value = match value {
                Value::String(value) => value.trim_matches(python_space).parse::<f64>().ok(),
                Value::Bool(value) => Some(if *value { 1.0 } else { 0.0 }),
                _ => value.as_f64(),
            }
            .ok_or(Error::InvalidResponse)? as f32;
            value
                .is_finite()
                .then_some(value)
                .ok_or(Error::InvalidResponse)
        })
        .collect()
}

/// Return the compatible index identity and one vector, or no active model.
/// Provider errors are deliberately redacted, and none authorizes a retry.
pub async fn query(
    settings: &Settings,
    decrypt: &impl Fn(&str) -> Option<String>,
    text: &str,
) -> Result<Option<(String, Vec<f32>)>, Error> {
    let normalized = text.trim_matches(python_space);
    if normalized.is_empty() || text.chars().count() > 1000 || text.contains('\0') {
        return Err(Error::InvalidQuery);
    }
    // Read-only configuration: the connection is gone before a provider is
    // contacted, so an embedding never holds a Service or Conversation lock.
    let Some(model) = selected(settings).await? else {
        return Ok(None);
    };
    let token = decrypt(&model.encrypted_key)
        .filter(|token| !token.is_empty())
        .ok_or(Error::Credential)?;
    let mut authorization =
        header::HeaderValue::from_str(&format!("Bearer {token}")).map_err(|_| Error::Credential)?;
    authorization.set_sensitive(true);
    let client = Client::builder()
        .http1_only()
        .pool_max_idle_per_host(0)
        .no_proxy()
        .timeout(DEADLINE)
        .redirect(Policy::none())
        .retry(reqwest::retry::never())
        .build()
        .map_err(|_| Error::Ambiguous)?;
    let mut response = client
        .post(model.endpoint)
        .header(header::CONNECTION, "close")
        .header(header::AUTHORIZATION, authorization)
        .json(&json!({"model":MODEL, "input":[normalized]}))
        .send()
        .await
        .map_err(|_| Error::Ambiguous)?;
    if !response.status().is_success() {
        return Err(Error::Rejected(response.status().as_u16()));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| Error::Ambiguous)? {
        if chunk.len() > MAX_RESPONSE.saturating_sub(bytes.len()) {
            return Err(Error::Ambiguous);
        }
        bytes.extend_from_slice(&chunk);
    }
    let response: Value = serde_json::from_slice(&bytes).map_err(|_| Error::InvalidResponse)?;
    Ok(Some((model.key, vector(&response)?)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_qualified_host_and_a_compatible_vector_are_usable() {
        assert_eq!(
            endpoint("https://openrouter.ai/api/v1/").unwrap().as_str(),
            "https://openrouter.ai/api/v1/embeddings"
        );
        for url in [
            "https://openrouter.ai.invalid/api/v1",
            "https://openrouter.ai@invalid.example/api/v1",
            "https://openrouter.ai/api/v1?trace=1",
            "http://192.0.2.1/api/v1",
        ] {
            assert!(endpoint(url).is_none());
        }
        assert_eq!(
            vector(&json!({"data":[{"embedding":[0.5,-0.5],"index":0}]})).unwrap(),
            vec![0.5, -0.5]
        );
        for malformed in [
            json!({"data":[{"embedding":[0.5],"index":1}]}),
            json!({"data":[{"embedding":[0.5]},{"embedding":[0.7]}]}),
            json!({"data":[{"embedding":[]}]}),
            json!({"data":[{"embedding":[1e40]}]}),
            json!({"embedding":["NaN"]}),
        ] {
            assert_eq!(vector(&malformed), Err(Error::InvalidResponse));
        }
    }
}
