use std::collections::BTreeSet;

use axum::{
    Json, Router,
    extract::{Path, State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
    routing::get,
};
use serde::{Deserialize, Serialize};

use super::{
    definitions::{Parameter, catalogue, find_parameter},
    reveal_managed_secret,
};
use crate::core::{
    authorize::{check_any_in, lock_any, require_any},
    http::{ApiError, AppState, localized},
    user::Actor,
};

#[cfg(test)]
mod tests;

#[derive(Serialize)]
struct PromptMetadata {
    default_value: &'static str,
    customized: bool,
    default_changed: bool,
}

#[derive(Serialize)]
struct Item {
    name: &'static str,
    value: Option<String>,
    secret: bool,
    configured: bool,
    prompt: Option<PromptMetadata>,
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
    prompt_action: Option<PromptAction>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum PromptAction {
    UseDefault,
    KeepCustom,
}

pub(crate) fn read_routes() -> Router<AppState> {
    Router::new().route("/api/params", get(list))
}

pub fn routes() -> Router<AppState> {
    read_routes()
        .route("/api/params/{name}", axum::routing::put(update))
}

fn codes(write: bool) -> Vec<&'static str> {
    catalogue()
        .iter()
        .filter_map(Parameter::privileges)
        .flat_map(|[read, edit]| {
            if write {
                [None, Some(edit)]
            } else {
                [Some(read), Some(edit)]
            }
        })
        .flatten()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

fn item(
    state: &AppState,
    parameter: &'static Parameter,
    stored: Option<String>,
    based_on: Option<&str>,
) -> Result<Item, ApiError> {
    let configured = match stored.as_deref() {
        Some(value) if !value.is_empty() && parameter.secret => {
            let encryption = state.encryption.as_deref().ok_or_else(ApiError::internal)?;
            !reveal_managed_secret(encryption, value).map_err(|error| {
                tracing::error!(parameter = parameter.name, %error, "Parameter decryption failed");
                ApiError::internal()
            })?.is_empty()
        }
        Some(value) => !value.is_empty(),
        None => false,
    };
    let prompt = parameter
        .prompt_default()
        .map(|default_value| PromptMetadata {
            default_value,
            customized: stored.is_some(),
            default_changed: stored.is_some()
                && based_on
                    .is_some_and(|digest| parameter.prompt_digest().as_deref() != Some(digest)),
        });
    Ok(Item {
        name: &parameter.name,
        value: parameter.display_value(stored),
        secret: parameter.secret,
        configured,
        prompt,
    })
}

async fn list(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<List>, ApiError> {
    require_any(&state.pool, &actor, &headers, &codes(false)).await?;
    let mut tx = state.pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await?;
    let mut authorized = Vec::new();
    let mut policies = std::collections::BTreeMap::new();
    for parameter in catalogue() {
        let Some(policy) = parameter.privileges() else {
            continue;
        };
        let allowed = match policies.get(&policy) {
            Some(allowed) => *allowed,
            None => {
                let allowed = check_any_in(&mut *tx, &actor, &policy).await?;
                policies.insert(policy, allowed);
                allowed
            }
        };
        if allowed {
            authorized.push(parameter.name.as_str());
        }
    }
    if authorized.is_empty() {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Missing parameter domain privilege",
        ));
    }
    let rows: Vec<(String, Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT name, value, default_digest FROM public.params WHERE name = ANY($1) ORDER BY name",
    )
    .bind(&authorized)
    .fetch_all(&mut *tx)
    .await?;
    let params = rows
        .into_iter()
        .filter_map(|(name, value, digest)| {
            find_parameter(&name).map(|parameter| item(&state, parameter, value, digest.as_deref()))
        })
        .collect::<Result<Vec<_>, _>>()?;
    tx.commit().await?;
    Ok(Json(List { params }))
}

async fn update(
    State(state): State<AppState>,
    actor: Actor,
    Path(name): Path<String>,
    headers: HeaderMap,
    body: Result<Json<Update>, JsonRejection>,
) -> Result<Json<Updated>, ApiError> {
    require_any(&state.pool, &actor, &headers, &codes(true)).await?;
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
    let parameter = find_parameter(&name).ok_or_else(&not_found)?;
    let [_, edit] = parameter.privileges().ok_or_else(&not_found)?;
    let mut tx = state.pool.begin().await?;
    if actor.web_session {
        actor.lock_web_session(&mut tx, &headers).await?;
    }
    if !lock_any(&mut tx, actor.user.id, actor.role_id, &[edit]).await? {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Missing parameter domain privilege",
        ));
    }
    if name == "goal.runtime.settings" {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Use the Goal settings API",
        ));
    }
    let Json(update) = body
        .map_err(|_| ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid parameter update"))?;
    let current_digest = parameter.prompt_digest();
    if update.prompt_action.is_some() && current_digest.is_none() {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "prompt_action is only valid for prompt parameters",
        ));
    }
    let (previous, previous_digest): (Option<String>, Option<String>) = sqlx::query_as(
        "SELECT value, default_digest FROM public.params WHERE name = $1 FOR UPDATE",
    )
    .bind(&name)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(not_found)?;
    let mut facts = Vec::new();
    let result = if parameter.secret && update.value.is_none() && !update.clear_secret {
        item(&state, parameter, previous, previous_digest.as_deref())?
    } else {
        let requested = match update.prompt_action {
            Some(PromptAction::UseDefault) => None,
            Some(PromptAction::KeepCustom) => previous.clone(),
            None if update.clear_secret => None,
            None => update.value,
        };
        let value = parameter
            .normalize(requested, super::is_dev())
            .map_err(|message| ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, message))?;
        let stored = match value {
            Some(value) if parameter.secret && !value.is_empty() => Some(
                state
                    .encryption
                    .as_deref()
                    .ok_or_else(ApiError::internal)?
                    .encrypt(&value),
            ),
            other => other,
        };
        if stored != previous {
            use crate::core::events::Fact;
            facts.push(if stored.is_none() { Fact::SettingsReset } else { Fact::SettingsUpdated });
            // Older rows can still use aliases or the implicit default. A
            // canonical rewrite alone must not signal a runtime transition.
            if matches!(name.as_str(), "DREAM_ENABLED" | "WEB_PUSH_DELAY_SECONDS" | "WEB_PUSH_VAPID_SUBJECT")
                && super::normalized_runtime_value(&name, previous.as_deref()) != stored
            {
                facts.push(match (name.as_str(), stored.as_deref()) {
                    ("DREAM_ENABLED", Some("true")) => Fact::DreamEnabled,
                    ("DREAM_ENABLED", _) => Fact::DreamDisabled,
                    _ => Fact::SettingsPushChanged,
                });
            }
        }
        sqlx::query(
            "UPDATE public.params SET value = $2, default_digest = COALESCE($3, default_digest) WHERE name = $1",
        ).bind(&name).bind(&stored).bind(&current_digest).execute(&mut *tx).await?;
        item(&state, parameter, stored, current_digest.as_deref())?
    };
    crate::core::events::commit(tx, facts).await?;
    Ok(Json(Updated {
        status: "success",
        item: result,
    }))
}
