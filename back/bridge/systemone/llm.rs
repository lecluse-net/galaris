use super::{Protocol, decision_endpoint};
use crate::{
    app::llm::provider_resources::{
        bearer, client, list_contains, model_from_wire, read_json, upstream,
    },
    core::http::ApiError,
};
use serde_json::{Value, json};

pub(crate) async fn decision_models(base: &str, key: Option<&str>) -> Result<Vec<Value>, ApiError> {
    let url = decision_endpoint(Protocol::SystemOne, base)
        .ok()
        .and_then(|endpoint| endpoint.join("models").ok())
        .ok_or_else(|| {
            ApiError::new(
                axum::http::StatusCode::UNPROCESSABLE_ENTITY,
                "Invalid decision provider URL",
            )
        })?;
    let response = crate::core::http::control_request(bearer(client()?.get(url), key), 30)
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
            if outputs.as_array().is_some_and(|values| !values.is_empty())
                && !list_contains(outputs, "decisions")
            {
                return None;
            }
            let mut model = model_from_wire(row, row["id"].is_null())?;
            model["service_capabilities"] = json!(["decision"]);
            Some(model)
        })
        .collect())
}
