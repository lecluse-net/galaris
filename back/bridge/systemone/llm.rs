use super::{Protocol, decision_endpoint};
use crate::core::http::ApiError;
use axum::http::StatusCode;
use serde_json::{Value, json};

fn upstream(detail: &'static str) -> ApiError {
    ApiError::new(StatusCode::BAD_GATEWAY, detail)
}

pub(crate) async fn decision_models<F>(
    base: &str,
    request: impl FnOnce(url::Url) -> Result<reqwest::RequestBuilder, ApiError>,
    read_json: impl FnOnce(reqwest::Response) -> F,
    project: impl Fn(&Value) -> Option<Value>,
) -> Result<Vec<Value>, ApiError>
where
    F: Future<Output = Result<Value, ApiError>>,
{
    let url = decision_endpoint(Protocol::SystemOne, base)
        .ok()
        .and_then(|endpoint| endpoint.join("models").ok())
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "Invalid decision provider URL",
            )
        })?;
    let response = crate::core::http::control_request(request(url)?, 30)
        .send()
        .await
        .map_err(|_| upstream("The provider request failed"))?;
    // A standalone decision server can expose inference without a model catalog.
    if matches!(response.status().as_u16(), 404 | 405 | 501) {
        return Ok(Vec::new());
    }
    if !response.status().is_success() {
        return Err(upstream("The provider rejected the model catalog request"));
    }
    let data = read_json(response).await?;
    let rows = data["models"]
        .as_array()
        .or_else(|| data["data"].as_array())
        .ok_or_else(|| upstream("The provider returned an invalid model catalog"))?;
    Ok(rows
        .iter()
        .filter_map(|row| {
            let outputs = &row["architecture"]["output_modalities"];
            if let Some(items) = outputs.as_array()
                && !items.is_empty()
                && !items.iter().any(|v| v.as_str().is_some_and(|s| s.eq_ignore_ascii_case("decisions")))
            {
                return None;
            }
            let mut model = project(row)?;
            model["service_capabilities"] = json!(["decision"]);
            Some(model)
        })
        .collect())
}
