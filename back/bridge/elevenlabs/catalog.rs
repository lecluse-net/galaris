use crate::app::llm::provider_resources::{self, catalog_json, client, resource};
use crate::app::llm::provider_specialized::*;
use crate::core::http::ApiError;
use axum::http::StatusCode;
use serde_json::{Value, json};
use std::collections::BTreeSet;

pub(crate) struct Resources;

#[async_trait::async_trait]
impl Catalog for Resources {
    async fn discover(&self, request: CatalogRequest<'_>) -> Result<Option<Vec<Value>>, ApiError> {
        let CatalogRequest {
            capability,
            base,
            key,
            ..
        } = request;
        let result = match capability {
            "music_generation" => Ok(static_models(&["music_v1", "music_v2", "music_v2_5"])),
            "sound_generation" => Ok(static_models(&["eleven_text_to_sound_v2"])),
            "transcription" => Ok([
                (
                    "scribe_v2",
                    "Scribe v2",
                    "Transcription multilingue avec diarisation.",
                ),
                (
                    "scribe_v2_realtime",
                    "Scribe v2 Realtime",
                    "Transcription temps réel à faible latence.",
                ),
            ]
            .into_iter()
            .map(|(id, name, description)| {
                let mut item = resource(id, name, "model", "provider-catalog");
                item["description"] = json!(description);
                item
            })
            .collect()),
            "speech" => elevenlabs(base, key).await,
            _ => Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "No catalog for this provider capability",
            )),
        };
        result.map(Some)
    }
}

fn static_models(ids: &[&str]) -> Vec<Value> {
    ids.iter()
        .map(|id| resource(id, id, "model", "provider-catalog"))
        .collect()
}

async fn elevenlabs(base: &str, key: Option<&str>) -> Result<Vec<Value>, ApiError> {
    let client = client()?;
    let base = base.trim_end_matches('/');
    let req = |url: reqwest::Url| {
        let request = client.get(url).header("Content-Type", "application/json");
        if let Some(key) = key {
            request.header("xi-api-key", key)
        } else {
            request
        }
    };
    let models = catalog_json(req(provider_resources::safe_endpoint(&format!(
        "{base}/models"
    ))?))
    .await?;
    let mut data = array(&models).iter().filter_map(|row| {
        let id = present(&row["model_id"]).filter(|_| row["can_do_text_to_speech"] == true)?;
        let mut model = resource(id, present(&row["name"]).unwrap_or(id), "model", "provider");
        model["description"] = row["description"].clone();
        model["pricing"] = json!({
            "unit":"character","character_multiplier":row["model_rates"]["character_cost_multiplier"],
            "discount_multiplier":row["model_rates"]["cost_discount_multiplier"],
        });
        Some(model)
    }).collect::<Vec<_>>();
    let voices_url = provider_resources::safe_endpoint(&format!(
        "{}/v2/voices",
        base.strip_suffix("/v1").unwrap_or(base)
    ))?;
    let mut next = None::<String>;
    let mut tokens = BTreeSet::new();
    let mut ids = BTreeSet::new();
    loop {
        let mut url = voices_url.clone();
        url.query_pairs_mut()
            .extend_pairs([("page_size", "100"), ("include_total_count", "false")]);
        if let Some(token) = next.as_deref() {
            url.query_pairs_mut().append_pair("next_page_token", token);
        }
        let page = catalog_json(req(url)).await?;
        for row in array(&page["voices"]) {
            let Some(id) = present(&row["voice_id"]).filter(|id| ids.insert((*id).to_owned()))
            else {
                continue;
            };
            let labels = row["labels"]
                .as_object()
                .into_iter()
                .flatten()
                .filter_map(|(name, value)| {
                    let value = match value {
                        Value::String(text) => text.clone(),
                        Value::Bool(v) => {
                            if *v {
                                "True".into()
                            } else {
                                "False".into()
                            }
                        }
                        Value::Number(number) => number.to_string(),
                        _ => return None,
                    };
                    Some(format!("{name}: {value}"))
                })
                .collect::<Vec<_>>()
                .join(", ");
            let description = [
                present(&row["description"]),
                present(&row["category"]),
                (!labels.is_empty()).then_some(labels.as_str()),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · ");
            data.push(voice(
                id,
                present(&row["name"]).unwrap_or(id),
                description,
                "provider",
            ));
        }
        next = present(&page["next_page_token"]).map(str::to_owned);
        if page["has_more"] != true
            || next
                .as_ref()
                .is_none_or(|token| !tokens.insert(token.clone()))
        {
            return Ok(data);
        }
    }
}

pub(crate) async fn quota(
    base: &str,
    key: Option<&str>,
    _management: Option<&str>,
) -> Result<Value, ApiError> {
    let mut windows = Vec::new();
    let scope = "account";
    let data = quota_payload(
        base.trim_end_matches('/'),
        "user/subscription",
        key,
        Some("xi-api-key"),
    )
    .await?;
    windows.extend(amount(
        "credits",
        "credits",
        unsigned(&data["character_count"]),
        unsigned(&data["character_limit"]),
        None,
        reset(&data["next_character_count_reset_unix"]),
    ));
    Ok(json!({"windows":windows,"scope":scope,"checked_at":chrono::Utc::now()}))
}
