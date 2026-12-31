use crate::app::llm::provider_resources::{self, catalog_json, client, upstream};
use crate::app::llm::provider_specialized::*;
use crate::core::http::ApiError;
use axum::http::StatusCode;
use serde_json::Value;

pub(crate) struct Resources;

#[async_trait::async_trait]
impl Catalog for Resources {
    async fn discover(&self, request: CatalogRequest<'_>) -> Result<Option<Vec<Value>>, ApiError> {
        let CatalogRequest {
            capability,
            base,
            key,
            refresh,
            ..
        } = request;
        let result = match capability {
            "speech" => {
                let Some(key) = key else {
                    return google_public_voices(refresh).await.map(Some);
                };
                let mut url = provider_resources::safe_endpoint(&format!(
                    "{}/voices",
                    base.trim_end_matches('/')
                ))?;
                url.query_pairs_mut().append_pair("key", key);
                let response = catalog_json(client()?.get(url)).await?;
                Ok(array(&response["voices"])
                    .iter()
                    .filter_map(|row| {
                        let id = present(&row["name"])?;
                        Some(voice(id, id, texts(&row["languageCodes"]), "provider"))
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

async fn google_public_voices(refresh: bool) -> Result<Vec<Value>, ApiError> {
    static PUBLIC: PublicVoices = PublicVoices::new();
    let voices = PUBLIC
        .names(
            "https://docs.cloud.google.com/text-to-speech/docs/list-voices-and-types?hl=en",
            refresh,
            |text| {
                text.split(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '-' | ':'))
                    .filter(|id| google_voice_name(id))
                    .collect()
            },
        )
        .await?;
    if voices.is_empty() {
        return Err(upstream(
            "The public voice catalog contains no recognized voice",
        ));
    }
    Ok(voices
        .iter()
        .map(|id| voice(id, id, String::new(), "provider-catalog"))
        .collect())
}

fn google_voice_name(id: &str) -> bool {
    let mut parts = id.splitn(3, '-');
    let (Some(lang), Some(country), Some(tail)) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    if !(2..=3).contains(&lang.len())
        || !lang.bytes().all(|c| c.is_ascii_lowercase())
        || country.len() != 2
        || !country.bytes().all(|c| c.is_ascii_uppercase())
    {
        return false;
    }
    {
        [
            "Chirp3-HD-",
            "Chirp-HD-",
            "Neural2-",
            "Standard-",
            "Studio-",
            "Wavenet-",
            "Polyglot-",
            "Journey-",
            "Casual-",
            "News-",
        ]
        .into_iter()
        .any(|prefix| {
            tail.strip_prefix(prefix).is_some_and(|suffix| {
                !suffix.is_empty() && suffix.bytes().all(|c| c.is_ascii_alphanumeric())
            })
        })
    }
}
