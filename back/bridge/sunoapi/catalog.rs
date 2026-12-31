use crate::app::llm::provider_resources::{resource, upstream};
use crate::app::llm::provider_specialized::*;
use crate::core::http::ApiError;
use axum::http::StatusCode;
use serde_json::{Value, json};

pub(crate) struct Resources;

#[async_trait::async_trait]
impl Catalog for Resources {
    async fn discover(&self, request: CatalogRequest<'_>) -> Result<Option<Vec<Value>>, ApiError> {
        let CatalogRequest { capability, .. } = request;
        let result = match capability {
            "music_generation" | "sound_generation" => {
                let sound = capability == "sound_generation";
                let ids: &[&str] = if sound {
                    &["sound:V5"]
                } else {
                    &["V4", "V4_5", "V4_5PLUS", "V4_5ALL", "V5", "V5_5"]
                };
                Ok(ids
                    .iter()
                    .map(|id| {
                        resource(
                            id,
                            &format!("SunoAPI.org {id}"),
                            if sound { "service" } else { "model" },
                            "provider-catalog",
                        )
                    })
                    .collect())
            }
            _ => Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "No catalog for this provider capability",
            )),
        };
        result.map(Some)
    }
}

pub(crate) async fn quota(
    base: &str,
    key: Option<&str>,
    _management: Option<&str>,
) -> Result<Value, ApiError> {
    let mut windows = Vec::new();
    let scope = "account";
    let data = quota_payload(base.trim_end_matches('/'), "generate/credit", key, None).await?;
    if data["code"] != 200 {
        return Err(upstream("SunoAPI quota is unavailable"));
    }
    windows.extend(amount(
        "credits",
        "credits",
        None,
        None,
        unsigned(&data["data"]),
        None,
    ));
    Ok(json!({"windows":windows,"scope":scope,"checked_at":chrono::Utc::now()}))
}
