use crate::app::llm::provider_resources::{catalog_json, client};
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
            configuration,
            key,
            refresh,
            ..
        } = request;
        let result = match capability {
            "speech" => {
                let Some(key) = key else {
                    static PUBLIC: PublicVoices = PublicVoices::new();
                    return azure_public_voices(&PUBLIC, super::PUBLIC_VOICES, refresh)
                        .await
                        .map(Some);
                };
                let endpoint = super::endpoint(super::PROVIDER_PROFILE.base_url, configuration)
                    .ok_or_else(|| {
                        ApiError::new(
                            StatusCode::BAD_REQUEST,
                            "A valid Azure Speech region is required",
                        )
                    })?;
                azure_voices(&endpoint, key).await
            }
            _ => Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "No catalog for this provider capability",
            )),
        };
        result.map(Some)
    }
}

pub(crate) async fn azure_voices(base: &str, key: &str) -> Result<Vec<Value>, ApiError> {
    let response = catalog_json(
        client()?
            .get(format!("{base}/voices/list"))
            .header("Ocp-Apim-Subscription-Key", key),
    )
    .await?;
    Ok(array(&response)
        .iter()
        .filter_map(|row| {
            let id = present(&row["ShortName"]).or_else(|| present(&row["Name"]))?;
            let name = present(&row["DisplayName"]).unwrap_or(id);
            let locale = present(&row["LocaleName"])
                .or_else(|| present(&row["Locale"]))
                .unwrap_or("");
            let styles = texts(&row["StyleList"]);
            let description = [locale, styles.as_str()]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(" · ");
            Some(voice(id, name, description, "provider"))
        })
        .collect())
}

pub(crate) async fn azure_public_voices(
    cache: &PublicVoices,
    url: &str,
    refresh: bool,
) -> Result<Vec<Value>, ApiError> {
    let names = cache.names(url, refresh, super::public_voices).await?;
    Ok(names
        .iter()
        .map(|name| {
            let locale = name.splitn(3, '-').take(2).collect::<Vec<_>>().join("-");
            voice(
                name,
                name,
                format!("Catalogue public · {locale}"),
                "public-catalog",
            )
        })
        .collect())
}
