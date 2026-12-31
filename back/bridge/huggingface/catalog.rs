use crate::app::llm::provider_resources::{client, read_json, resource, upstream};
use crate::app::llm::provider_specialized::*;
use crate::core::http::ApiError;
use axum::http::StatusCode;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

pub(crate) struct Resources;

#[async_trait::async_trait]
impl Catalog for Resources {
    async fn discover(&self, request: CatalogRequest<'_>) -> Result<Option<Vec<Value>>, ApiError> {
        if matches!(request.capability, "chat" | "vision") {
            return Ok(None);
        }
        huggingface(request.key, request.capability).await.map(Some)
    }
}

async fn huggingface(key: Option<&str>, capability: &str) -> Result<Vec<Value>, ApiError> {
    const HUB: &str = "https://huggingface.co/api/models";
    let key = key.ok_or_else(|| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            "A Hugging Face inference token is required",
        )
    })?;
    let tasks: &[&str] = match capability {
        "embedding" => &["feature-extraction", "sentence-similarity"],
        "transcription" => &["automatic-speech-recognition"],
        "speech" => &["text-to-speech"],
        "image_generation" => &["text-to-image"],
        _ => return Ok(Vec::new()),
    };
    let backends = match capability {
        "image_generation" => "hf-inference",
        "speech" => "deepinfra",
        _ => "hf-inference,deepinfra",
    };
    let client = client()?;
    let mut result = BTreeMap::new();
    for &task in tasks {
        let mut url = reqwest::Url::parse(HUB).expect("constant URL");
        url.query_pairs_mut().extend_pairs([
            ("inference_provider", backends),
            ("pipeline_tag", task),
            ("limit", "100"),
            ("expand", "inferenceProviderMapping"),
            ("expand", "tags"),
        ]);
        let mut visited = BTreeSet::new();
        loop {
            if !visited.insert(url.to_string()) {
                return Err(upstream(
                    "The Hugging Face catalog did not finish paginating",
                ));
            }
            let request = client.get(url.clone()).bearer_auth(key);
            let response = crate::core::http::control_request(request, 30)
                .send()
                .await
                .map_err(|_| upstream("Hugging Face model discovery failed"))?;
            if !response.status().is_success() {
                return Err(upstream("Hugging Face rejected model discovery"));
            }
            let next = response
                .headers()
                .get(reqwest::header::LINK)
                .and_then(|v| v.to_str().ok())
                .and_then(hf_next)
                .map(str::to_owned);
            let page = read_json(response).await?;
            for row in page
                .as_array()
                .ok_or_else(|| upstream("Invalid Hugging Face catalog"))?
            {
                let Some(id) = present(&row["id"]).filter(|id| super::hub_model(id).is_some())
                else {
                    continue;
                };
                let mapping = &row["inferenceProviderMapping"];
                let accepts = |name: &str, route: &Value| {
                    let Some(route_task) = route["task"].as_str() else {
                        return false;
                    };
                    if !backends.split(',').any(|allowed| name == allowed)
                        || route["status"] != "live"
                        || !tasks.contains(&route_task)
                        || present(&route["providerId"]).is_none()
                    {
                        return false;
                    }
                    route_task != "sentence-similarity"
                        || (name == "hf-inference"
                            && array(&row["tags"])
                                .iter()
                                .any(|tag| tag == "feature-extraction"))
                };
                if !mapping
                    .as_object()
                    .is_some_and(|items| items.iter().any(|(name, route)| accepts(name, route)))
                    && !array(mapping).iter().any(|route| {
                        route["provider"]
                            .as_str()
                            .is_some_and(|name| accepts(name, route))
                    })
                {
                    continue;
                }
                let mut model = resource(id, id, "model", "huggingface");
                model["status"] = json!("live");
                result.insert(id.to_owned(), model);
            }
            let Some(next) = next else {
                break;
            };
            let parsed = reqwest::Url::parse(&next)
                .map_err(|_| upstream("Invalid Hugging Face catalog continuation"))?;
            if parsed.scheme() != "https"
                || parsed.host_str() != Some("huggingface.co")
                || parsed.port().is_some()
                || parsed.path() != "/api/models"
                || !parsed.username().is_empty()
                || parsed.password().is_some()
                || parsed.fragment().is_some()
            {
                return Err(upstream("Invalid Hugging Face catalog continuation"));
            }
            url = parsed;
        }
    }
    Ok(result.into_values().collect())
}

fn hf_next(header: &str) -> Option<&str> {
    header.split(',').find_map(|part| {
        let (url, parameters) = part.trim().split_once('>')?;
        parameters
            .split(';')
            .map(str::trim)
            .any(|p| p == "rel=\"next\"" || p == "rel=next")
            .then(|| url.strip_prefix('<'))
            .flatten()
    })
}
