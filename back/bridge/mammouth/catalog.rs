use crate::app::llm::provider_resources::{
    self, add_capability, catalog_json, client, number, resource, upstream,
};
use crate::app::llm::provider_specialized::*;
use crate::core::http::ApiError;
use axum::http::StatusCode;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

pub(crate) struct Resources;

#[async_trait::async_trait]
impl Catalog for Resources {
    async fn discover(&self, request: CatalogRequest<'_>) -> Result<Option<Vec<Value>>, ApiError> {
        let rows = mammouth(request.base, request.capability).await?;
        if request.probe || !rows.is_empty() {
            verify_mammouth(request.base, request.key, &rows).await?;
        }
        Ok(Some(rows))
    }

    async fn metadata(
        &self,
        base: &str,
        _: Option<&str>,
        id: &str,
    ) -> Result<Option<Value>, ApiError> {
        Ok(mammouth(base, "")
            .await?
            .into_iter()
            .find(|row| row["id"] == id))
    }
}

async fn mammouth(base: &str, capability: &str) -> Result<Vec<Value>, ApiError> {
    let base = base.trim_end_matches('/');
    let root = base.strip_suffix("/v1").unwrap_or(base);
    let client = client()?;
    let (models, details) = tokio::try_join!(
        catalog_json(client.get(format!("{root}/public/models"))),
        catalog_json(client.get(format!("{root}/public/model/info"))),
    )?;
    let detail: BTreeMap<_, _> = array(&details["data"])
        .iter()
        .filter_map(|row| Some((row["model_name"].as_str()?, &row["model_info"])))
        .collect();
    let mut ids = BTreeSet::new();
    let mut result = Vec::new();
    for row in array(&models["data"]) {
        let Some(id) = present(&row["id"]).filter(|id| ids.insert(*id)) else {
            continue;
        };
        let empty = Value::Null;
        let info = detail.get(id).copied().unwrap_or(&empty);
        let mode = info["mode"].as_str();
        if !matches!(
            mode,
            None | Some("chat" | "completion" | "embedding" | "image_generation")
        ) {
            continue;
        }
        let lower = id.rsplit('/').next().unwrap_or(id).to_ascii_lowercase();
        let kind = if mode == Some("embedding") || lower.starts_with("text-embedding-") {
            "embedding"
        } else if mode == Some("image_generation")
            || lower.starts_with("gpt-image-")
            || (lower.starts_with("gemini-") && lower.contains("-image"))
        {
            "image_generation"
        } else {
            "chat"
        };
        let mut model = resource(
            id,
            id,
            if id == "mammouth-recommended" {
                "preset"
            } else {
                "model"
            },
            "mammouth",
        );
        let modality = json!({
            "input_text":true,"output_text":kind=="chat","output_image":kind=="image_generation",
            "input_image":kind!="embedding" && info["supports_vision"]==true,
            "input_file":kind!="embedding" && info["supports_pdf_input"]==true,
            "input_audio":kind=="chat" && info["supports_audio_input"]==true,
            "input_video":kind=="chat" && info["supports_video_input"]==true,
            "output_file":false,"output_audio":false,
        });
        add_capability(&mut model, kind);
        if kind == "chat" {
            for (field, cap) in [
                ("input_image", "vision"),
                ("input_audio", "audio_understanding"),
                ("input_video", "video_understanding"),
            ] {
                if modality[field] == true {
                    add_capability(&mut model, cap);
                }
            }
        }
        if !capability.is_empty()
            && !array(&model["service_capabilities"])
                .iter()
                .any(|v| v == capability)
        {
            continue;
        }
        model["known_modalities"] = json!(
            modality
                .as_object()
                .into_iter()
                .flat_map(serde_json::Map::keys)
                .collect::<Vec<_>>()
        );
        model["modalities"] = modality;
        model["context_length"] = json!(
            row["model_info"]["max_input_tokens"]
                .as_i64()
                .or_else(|| info["max_input_tokens"].as_i64())
                .filter(|n| *n > 0)
        );
        let mut prices = serde_json::Map::new();
        for (src, dst, units) in [
            ("input_cost_per_token", "input", 1_000_000.0),
            ("output_cost_per_token", "output", 1_000_000.0),
            ("cache_read_input_token_cost", "cached_input", 1_000_000.0),
            (
                "cache_creation_input_token_cost",
                "cache_write",
                1_000_000.0,
            ),
            ("input_cost_per_image", "input_cost_per_image", 1.0),
            ("output_cost_per_image", "output_cost_per_image", 1.0),
        ] {
            if let Some(rate) = number(&row["model_info"][src])
                .or_else(|| number(&info[src]))
                .filter(|n| *n >= 0.0 && (*n * units).is_finite())
            {
                prices.insert(dst.into(), json!(rate * units));
            }
        }
        model["pricing"] = Value::Object(prices);
        result.push(model);
    }
    Ok(result)
}

async fn verify_mammouth(base: &str, key: Option<&str>, models: &[Value]) -> Result<(), ApiError> {
    let key = key.ok_or_else(|| {
        ApiError::new(StatusCode::BAD_REQUEST, "A Mammouth credential is required")
    })?;
    let id = models
        .first()
        .and_then(|row| row["id"].as_str())
        .ok_or_else(|| upstream("Mammouth returned no matching model"))?;
    let mut url = provider_resources::safe_endpoint(base)?;
    let add_prefix = !url.path().trim_end_matches('/').ends_with("/v1");
    {
        let mut segments = url
            .path_segments_mut()
            .map_err(|_| upstream("Invalid Mammouth endpoint"))?;
        segments.pop_if_empty();
        if add_prefix {
            segments.push("v1");
        }
        segments.extend(["models", id]);
    }
    catalog_json(client()?.get(url).bearer_auth(key)).await?;
    Ok(())
}

pub(crate) async fn quota(
    _base: &str,
    key: Option<&str>,
    _management: Option<&str>,
) -> Result<Value, ApiError> {
    let mut windows = Vec::new();
    let scope = "api_key";
    let base = super::PROVIDER_PROFILE.base_url;
    let root = base.strip_suffix("/v1").unwrap_or(base);
    let data = quota_payload(root, "key/info", key, None).await?;
    let info = &data["info"];
    windows.extend(amount(
        "budget",
        "USD",
        unsigned(&info["spend"]),
        unsigned(&info["max_budget"]),
        None,
        reset(&info["budget_reset_at"]),
    ));

    Ok(json!({"windows":windows,"scope":scope,"checked_at":chrono::Utc::now()}))
}
