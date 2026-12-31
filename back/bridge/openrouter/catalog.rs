use crate::app::llm::provider_resources::{
    append, bearer, catalog_json, client, model_from_wire, number, safe_endpoint,
};
use crate::app::llm::provider_specialized::*;
use crate::core::http::ApiError;
use axum::http::StatusCode;
use serde_json::{Value, json};

pub(crate) struct Resources;

#[async_trait::async_trait]
impl Catalog for Resources {
    fn query(
        &self,
        capability: &str,
    ) -> (&'static str, Option<(&'static str, &'static str)>, bool) {
        match capability {
            "embedding" => ("embeddings/models", None, true),
            "image_generation" => ("images/models", None, true),
            "vision" | "audio_understanding" | "video_understanding" => {
                ("models", Some(("output_modalities", "text")), false)
            }
            "decision" => ("models", Some(("output_modalities", "decisions")), false),
            "music_generation" => ("models", Some(("output_modalities", "audio")), false),
            "speech" => ("models", Some(("output_modalities", "speech")), true),
            "transcription" => ("models", Some(("output_modalities", "transcription")), true),
            _ => ("models", Some(("output_modalities", "text")), true),
        }
    }

    fn accepts(&self, model: &Value, capability: &str) -> Option<bool> {
        (capability == "music_generation").then(|| {
            matches!(
                model["id"].as_str(),
                Some("google/lyria-3-pro-preview" | "google/lyria-3-clip-preview")
            )
        })
    }

    async fn discover(&self, request: CatalogRequest<'_>) -> Result<Option<Vec<Value>>, ApiError> {
        if request.probe {
            verify_openrouter(request.base, request.key).await?;
        }
        Ok(None)
    }

    async fn metadata(
        &self,
        base: &str,
        key: Option<&str>,
        id: &str,
    ) -> Result<Option<Value>, ApiError> {
        openrouter_metadata(base, key, id).await
    }
}

async fn verify_openrouter(base: &str, key: Option<&str>) -> Result<(), ApiError> {
    let data = quota_payload(base, "key", key, None).await?;
    if data["data"]["is_management_key"] != false {
        return Err(ApiError::new(
            StatusCode::UNAUTHORIZED,
            "OpenRouter requires an inference API key",
        ));
    }
    Ok(())
}

async fn openrouter_metadata(
    base: &str,
    key: Option<&str>,
    id: &str,
) -> Result<Option<Value>, ApiError> {
    let mut url = safe_endpoint(&append(base, "models"))?;
    url.query_pairs_mut()
        .append_pair("output_modalities", "all");
    let data = catalog_json(bearer(client()?.get(url), key)).await?;
    Ok(data["data"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|row| row["id"] == id)
        .and_then(|row| model_from_wire(row, false)))
}

pub(crate) async fn quota(
    _base: &str,
    key: Option<&str>,
    management: Option<&str>,
) -> Result<Value, ApiError> {
    let mut windows = Vec::new();
    let mut scope = "account";
    let base = super::PROVIDER_PROFILE.base_url;
    let use_management;
    let info;
    if management.is_some() {
        use_management = true;
        info = Value::Null;
    } else {
        info = quota_payload(base, "key", key, None).await?;
        use_management = info["data"]["is_management_key"] == true;
    }
    if use_management {
        let data = quota_payload(base, "credits", management.or(key), None).await?;
        let balance = unsigned(&data["data"]["total_credits"])
            .zip(unsigned(&data["data"]["total_usage"]))
            .map(|(total, used)| total - used);
        windows.extend(amount("balance", "USD", None, None, balance, None));
    } else {
        windows.extend(amount(
            "budget",
            "USD",
            None,
            None,
            number(&info["data"]["limit_remaining"]),
            None,
        ));
        scope = "api_key";
    }
    Ok(json!({"windows":windows,"scope":scope,"checked_at":chrono::Utc::now()}))
}
