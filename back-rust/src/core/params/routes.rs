use axum::{
    Json, Router,
    extract::{Path, State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
    routing::get,
};
use serde::{Deserialize, Serialize};

use super::{
    definitions::{PARAMETERS, Parameter},
    stored_value,
};
use crate::core::{
    authorize::require_any,
    http::{ApiError, AppState, localized},
    user::Actor,
};

#[derive(Serialize)]
struct Item {
    name: &'static str,
    value: Option<String>,
    secret: bool,
    configured: bool,
    prompt: Option<()>,
}

#[derive(Serialize)]
struct List {
    params: Vec<Item>,
}

#[derive(Serialize)]
struct Updated {
    status: &'static str,
    #[serde(flatten)]
    item: Item,
}

#[derive(Deserialize)]
struct Update {
    value: Option<String>,
    #[serde(default)]
    clear_secret: bool,
    prompt_action: Option<String>,
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/params", get(list))
        .route("/api/params/{name}", axum::routing::put(update))
}

fn item(state: &AppState, parameter: &Parameter, stored: Option<String>) -> Result<Item, ApiError> {
    let secret = parameter.secret();
    let configured = if secret {
        match stored.as_deref() {
            Some(value) if !value.is_empty() => {
                let encryption = state.encryption.as_deref().ok_or_else(ApiError::internal)?;
                !encryption.decrypt(value).map_err(|error| { tracing::error!(parameter = parameter.name, %error, "Parameter decryption failed"); ApiError::internal() })?.is_empty()
            }
            _ => false,
        }
    } else {
        stored.as_deref().is_some_and(|value| !value.is_empty())
    };
    Ok(Item {
        name: parameter.name,
        value: if secret { None } else { stored },
        secret,
        configured,
        prompt: None,
    })
}

async fn list(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<List>, ApiError> {
    require_any(
        &state.pool,
        &actor,
        &headers,
        &["PARAMS_ACCESS", "PARAMS_EDIT"],
    )
    .await?;
    let names = PARAMETERS
        .iter()
        .map(|parameter| parameter.name)
        .collect::<Vec<_>>();
    let rows: Vec<(String, Option<String>)> =
        sqlx::query_as("SELECT name, value FROM params WHERE name = ANY($1) ORDER BY name")
            .bind(&names)
            .fetch_all(&state.pool)
            .await?;
    let params = rows
        .into_iter()
        .filter_map(|(name, value)| {
            PARAMETERS
                .iter()
                .find(|parameter| parameter.name == name)
                .map(|parameter| item(&state, parameter, value))
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Json(List { params }))
}

async fn update(
    State(state): State<AppState>,
    actor: Actor,
    Path(name): Path<String>,
    headers: HeaderMap,
    body: Result<Json<Update>, JsonRejection>,
) -> Result<Json<Updated>, ApiError> {
    require_any(&state.pool, &actor, &headers, &["PARAMS_EDIT"]).await?;
    let not_found = || {
        ApiError::new(
            StatusCode::NOT_FOUND,
            localized(
                &headers,
                [
                    "Parameter '${name}' not found",
                    "Paramètre « ${name} » introuvable",
                    "未找到参数 ${name}",
                ],
            )
            .replace("${name}", &name),
        )
    };
    let parameter = PARAMETERS
        .iter()
        .find(|parameter| parameter.name == name)
        .ok_or_else(&not_found)?;
    let Json(update) = body
        .map_err(|_| ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid parameter update"))?;
    if update.prompt_action.is_some() {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "prompt_action is only valid for prompt parameters",
        ));
    }
    let stored = if parameter.secret() && update.value.is_none() && !update.clear_secret {
        stored_value(&state.pool, &name).await?
    } else {
        let value = parameter
            .normalize(if update.clear_secret {
                None
            } else {
                update.value
            })
            .map_err(|message| ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, message))?;
        let stored = if parameter.secret() && !value.is_empty() {
            state
                .encryption
                .as_deref()
                .ok_or_else(ApiError::internal)?
                .encrypt(&value)
        } else {
            value
        };
        sqlx::query_scalar("UPDATE params SET value = $2 WHERE name = $1 RETURNING value")
            .bind(&name)
            .bind(stored)
            .fetch_optional(&state.pool)
            .await?
            .ok_or_else(not_found)?
    };
    Ok(Json(Updated {
        status: "success",
        item: item(&state, parameter, stored)?,
    }))
}
