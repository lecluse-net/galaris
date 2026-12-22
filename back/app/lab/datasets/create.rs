//! Dataset-owned prompts are resolved only at creation. Subsequent changes to
//! production settings must not change the conditions of an experiment.
use super::{Dataset, access, cases::Case, configuration, missing_dataset};
use crate::core::{
    authorize,
    http::{ApiError, AppState},
    params,
    user::Actor,
};
use axum::{
    Json,
    extract::{Path, State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::LazyLock};
use uuid::Uuid;

#[derive(Deserialize)]
pub(super) struct Template {
    pub(super) system_prompt: Option<String>,
    pub(super) input_data: Value,
    pub(super) expected_output: Value,
}

pub(super) fn template(mechanism: &str) -> Result<&'static Template, ApiError> {
    static TEMPLATES: LazyLock<BTreeMap<String, Template>> = LazyLock::new(|| {
        serde_json::from_str(include_str!("templates.json")).expect("packaged Lab templates")
    });
    TEMPLATES.get(mechanism).ok_or_else(ApiError::internal)
}

const OPERATING: &str = "ai.galaris-operating-prompt";
const EXECUTORS: [(&str, &str); 3] = [
    ("work", "ai.executor-system-prompt"),
    ("conversation", "ai.conversation-executor-system-prompt"),
    ("voice", "ai.voice-executor-system-prompt"),
];

const ACTION_POLICY: &str = "ai.conversation-action-policy";

fn suffix(stored: &BTreeMap<String, Option<String>>, key: &str) -> Result<String, ApiError> {
    let source = [OPERATING, key]
        .into_iter()
        .filter_map(|name| {
            stored.get(name).and_then(Option::as_deref)
                .or_else(|| params::prompt_default(name))
                .map(str::trim)
                .filter(|text| !text.is_empty())
        })
        .collect::<Vec<_>>()
        .join("\n\n");
    // A Lab template has no selected agent or active accounts.
    let stage = match key {
        crate::app::agent::prompts::WORK => "work",
        crate::app::agent::prompts::CHAT => "chat",
        _ => "voice",
    };
    Ok(params::prompt::render(&source, stage, &[]).map_err(|_| invalid())?.trim().to_owned())
}

/// Resolve only the needed live text, in one snapshot. A frozen suffix
/// never falls back to the current executor instructions.
pub(super) async fn executor_settings(
    db: &mut sqlx::PgConnection,
    mechanism: &str,
    saved: Option<String>,
    include_policy: bool,
) -> Result<(String, String), ApiError> {
    let kind = mechanism.strip_suffix("_executor").ok_or_else(invalid)?;
    let (_, key) = EXECUTORS.into_iter().find(|(name, _)| *name == kind).ok_or_else(invalid)?;
    let needs_policy = include_policy && kind != "work";
    let mut keys = Vec::with_capacity(3);
    if saved.is_none() {
        keys.extend([OPERATING, key]);
    }
    if needs_policy {
        keys.push(ACTION_POLICY);
    }
    let stored = if keys.is_empty() {
        BTreeMap::new()
    } else {
        params::stored_values_in(db, &keys).await?
    };
    let instructions = match saved {
        Some(text) => text.trim().to_owned(),
        None => suffix(&stored, key)?,
    };
    let policy = if needs_policy {
        stored.get(ACTION_POLICY).and_then(Option::as_deref)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| params::prompt_default(ACTION_POLICY))
            .ok_or_else(ApiError::internal)?
            .trim()
            .to_owned()
    } else {
        String::new()
    };
    Ok((instructions, policy))
}

pub(super) async fn executor_prompts(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let codes = EXECUTORS
        .into_iter()
        .flat_map(|(name, _)| {
            super::read_privileges(&format!("{name}_executor")).expect("executor privileges")
        })
        .collect::<Vec<_>>();
    authorize::require_any(&state.pool, &actor, &headers, &codes).await?;
    let names = [OPERATING, EXECUTORS[0].1, EXECUTORS[1].1, EXECUTORS[2].1];
    let stored = params::stored_values_in(&state.pool, &names).await?;
    let defaults = EXECUTORS.into_iter()
        .map(|(executor, key)| Ok((executor, suffix(&stored, key)?)))
        .collect::<Result<BTreeMap<_, _>, ApiError>>()?;
    Ok(Json(json!({"defaults":defaults})))
}

pub(super) fn invalid() -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid evaluation input")
}

pub(super) fn valid_name(name: &str, max: usize) -> bool {
    !name.trim().is_empty() && !name.contains('\0') && name.chars().count() <= max
}

#[derive(Deserialize)]
pub(super) struct NewDataset {
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default = "work")]
    purpose: String,
    prompt_suffix: Option<String>,
    #[serde(default = "dispatcher")]
    mechanism: String,
}

fn work() -> String {
    "work".into()
}
fn dispatcher() -> String {
    "dispatcher".into()
}

pub(super) async fn preview(
    tx: &mut sqlx::PgConnection,
    mechanism: &str,
    prompt_suffix: Option<String>,
) -> Result<(Value, Option<String>), ApiError> {
    let template = template(mechanism)?;
    let mut suffix = None;
    let config = match mechanism {
        "planner" | "memory_extraction" | "topic_classification" => {
            configuration::defaults(tx, mechanism).await?
        }
        "goal_tracking" => {
            let key = "ai.goal-tracking-system-prompt";
            let value = params::stored_value_in(&mut *tx, key).await?;
            let prompt = value
                .as_deref()
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .or_else(|| params::prompt_default(key))
                .ok_or_else(ApiError::internal)?;
            json!({"system_prompt":prompt})
        }
        key if key.ends_with("_executor") => {
            suffix = Some(executor_settings(tx, key, prompt_suffix, false).await?.0);
            json!({})
        }
        _ => {
            json!({"system_prompt":template.system_prompt.as_deref().ok_or_else(ApiError::internal)?})
        }
    };
    Ok((config, suffix))
}

pub(super) async fn dataset(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(mechanism): Path<String>,
    body: Result<Json<NewDataset>, JsonRejection>,
) -> Result<(StatusCode, Json<Dataset>), ApiError> {
    let Json(input) = body.map_err(|_| invalid())?;
    if !valid_name(&input.name, 300)
        || input.description.chars().count() > 10000
        || input.description.contains('\0')
        || !matches!(input.purpose.as_str(), "work" | "validation" | "holdout")
        || (mechanism == "dispatcher" && input.mechanism != "dispatcher")
        || input
            .prompt_suffix
            .as_ref()
            .is_some_and(|s| s.chars().count() > 50000 || s.contains('\0'))
    {
        return Err(invalid());
    }
    let mut tx = access(&state, &actor, &headers, &mechanism, true).await?;
    let (config, suffix) = preview(&mut tx, &mechanism, input.prompt_suffix).await?;
    let parameters = super::edit::defaults(&mechanism)?;
    let row = super::store::NewDataset {
        mechanism: &mechanism,
        name: input.name.trim(),
        description: input.description.trim(),
        purpose: &input.purpose,
        suffix: suffix.as_deref(),
        configuration: &config,
        parameters,
    }
    .insert(&mut tx, Some(actor.user.id))
    .await?;
    crate::core::events::Fact::LabDatasetCreated.commit(tx).await?;
    Ok((StatusCode::CREATED, Json(row)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct NewCase {
    name: String,
}

pub(super) async fn case(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path((mechanism, id)): Path<(String, Uuid)>,
    body: Result<Json<NewCase>, JsonRejection>,
) -> Result<(StatusCode, Json<Case>), ApiError> {
    let Json(input) = body.map_err(|_| invalid())?;
    if !valid_name(&input.name, 400) {
        return Err(invalid());
    }
    let mut tx = access(&state, &actor, &headers, &mechanism, true).await?;
    let template = template(&mechanism)?;
    let row = super::store::insert_case(
        &mut tx,
        &mechanism,
        id,
        input.name.trim(),
        template,
        Some(actor.user.id),
    )
    .await?
    .ok_or_else(|| missing_dataset(&headers))?;
    crate::core::events::Fact::LabCaseAdded.commit(tx).await?;
    Ok((StatusCode::CREATED, Json(row)))
}
