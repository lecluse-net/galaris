//! Dataset preview uses read rights and the same snapshot for prompt settings.
use super::super::{access, missing_dataset};
use super::{create, executor, resolve};
use crate::core::{
    http::{ApiError, AppState},
    user::Actor,
};
use axum::{
    Json,
    extract::{Path, State, rejection::JsonRejection},
    http::HeaderMap,
};
use serde_json::Value;
use uuid::Uuid;

pub(in crate::app::lab::datasets) async fn handle(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path((key, id)): Path<(String, String)>,
    data: Result<Json<Value>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let mut tx = access(&state, &actor, &headers, &key, false).await?;
    let id = Uuid::parse_str(&id).map_err(|_| create::invalid())?;
    let Json(item) = data.map_err(|_| create::invalid())?;
    if item.get("variable_value").is_none()
        || item.get("context").is_some_and(|v| !v.is_object())
        || item.as_object().is_none_or(|m| {
            m.keys()
                .any(|k| !matches!(k.as_str(), "variable_value" | "context"))
        })
    {
        return Err(create::invalid());
    }
    let (config, raw, suffix): (Value, Value, Option<String>) = sqlx::query_as(
        "SELECT configuration,parameters,prompt_suffix FROM lab_evaluation_datasets
         WHERE id=$1 AND mechanism=$2 AND deleted_at IS NULL",
    )
    .bind(id)
    .bind(&key)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| missing_dataset(&headers))?;
    let settings = if key.ends_with("_executor") {
        Some(executor::settings(&mut tx, &key, suffix).await?)
    } else {
        None
    };
    tx.commit().await?;
    let mut result = match settings {
        Some((suffix, policy)) => executor::resolve(&key, config, raw, &item, &suffix, &policy),
        None => resolve(&key, config, raw, &item),
    }
    .map_err(|_| create::invalid())?;
    // The full tree is retained only in benchmark run snapshots.
    result
        .as_object_mut()
        .ok_or_else(ApiError::internal)?
        .remove("system_tree");
    Ok(Json(result))
}
