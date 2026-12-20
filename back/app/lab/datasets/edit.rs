use super::{
    Dataset, access, configuration,
    create::{invalid, valid_name},
    missing_dataset,
};
use crate::app::lab::catalogue::{EDITOR, EditorMechanism, REGISTRY};
use crate::core::{
    authorize,
    http::{ApiError, AppState, localized},
    user::Actor,
};
use axum::{
    Json, Router,
    extract::{Path, State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
    routing::{get, patch},
};
use caseless::Caseless;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashSet},
    sync::LazyLock,
};
use uuid::Uuid;

struct Validator {
    parameters: jsonschema::Validator,
    configuration: jsonschema::Validator,
    defaults: &'static Value,
}

static VALIDATORS: LazyLock<BTreeMap<&'static str, Validator>> = LazyLock::new(|| {
    REGISTRY
        .iter()
        .map(|definition| {
            let key = definition["key"].as_str().expect("Lab key");
            let contract = &definition["contract"];
            (
                key,
                Validator {
                    parameters: jsonschema::validator_for(&contract["parameters_schema"])
                        .expect("Lab parameters schema"),
                    configuration: jsonschema::validator_for(&definition["configuration_schema"])
                        .expect("Lab configuration schema"),
                    defaults: &contract["parameter_defaults"],
                },
            )
        })
        .collect()
});

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/evaluation/mechanisms", get(mechanisms))
        .route(
            "/api/evaluation/{mechanism}/datasets/{id}/configuration",
            patch(update_configuration),
        )
}

async fn mechanisms(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<&'static [EditorMechanism]>, ApiError> {
    static CODES: LazyLock<Vec<&str>> = LazyLock::new(|| {
        REGISTRY
            .iter()
            .filter_map(|m| super::read_privileges(m["key"].as_str()?))
            .flatten()
            .collect()
    });
    authorize::require_any(&state.pool, &actor, &headers, &CODES).await?;
    Ok(Json(&EDITOR))
}

pub(super) fn defaults(mechanism: &str) -> Result<&'static Value, ApiError> {
    VALIDATORS
        .get(mechanism)
        .map(|v| v.defaults)
        .ok_or_else(ApiError::internal)
}

pub(super) fn parameters(mechanism: &str, mut input: Value) -> Result<Value, ApiError> {
    let validator = VALIDATORS.get(mechanism).ok_or_else(invalid)?;
    let fields = input.as_object_mut().ok_or_else(invalid)?;
    if mechanism == "planner" {
        fields.remove("max_nodes");
    }
    if !validator.parameters.is_valid(&input) {
        return Err(invalid());
    }
    let mut result = validator.defaults.clone();
    for (name, value) in input.as_object().ok_or_else(invalid)? {
        if name == "pipeline_policy" && mechanism == "dispatcher" {
            result[name]
                .as_object_mut()
                .ok_or_else(ApiError::internal)?
                .extend(value.as_object().ok_or_else(invalid)?.clone());
        } else {
            result[name] = value.clone();
        }
    }
    Ok(result)
}

pub(super) fn validated_config(mechanism: &str, mut config: Value) -> Result<Value, ApiError> {
    let validator = VALIDATORS.get(mechanism).ok_or_else(invalid)?;
    if !validator.configuration.is_valid(&config) {
        return Err(invalid());
    }
    match mechanism {
        "planner" | "memory_extraction" | "topic_classification" => {
            configuration::normalize(mechanism, &mut config).map_err(|_| invalid())?;
        }
        key if key.ends_with("_executor") => {}
        _ if config
            .as_object()
            .is_none_or(|o| o.len() != 1 || !config["system_prompt"].is_string()) =>
        {
            return Err(invalid());
        }
        _ => {}
    }
    if mechanism == "topic_classification" {
        let prior = &config["prior"];
        if prior["absolute_scale_seconds"]
            .as_f64()
            .is_none_or(|v| v <= 0.)
            || ["beta_absolute", "beta_relative"]
                .into_iter()
                .any(|key| prior[key].as_f64().is_none_or(|v| v < 0.))
            || prior["fallback_probability"]
                .as_f64()
                .is_none_or(|v| !(0.0..=1.0).contains(&v))
        {
            return Err(invalid());
        }
        let mut titles = HashSet::new();
        for topic in config["topics"].as_array_mut().ok_or_else(invalid)? {
            for key in ["title", "description"] {
                topic[key] = json!(topic[key].as_str().ok_or_else(invalid)?.trim());
            }
            if !titles.insert(
                topic["title"]
                    .as_str()
                    .ok_or_else(invalid)?
                    .chars()
                    .default_case_fold()
                    .collect::<String>(),
            ) {
                return Err(invalid());
            }
            let mut seen = HashSet::new();
            let words = topic["keywords"]
                .as_array()
                .ok_or_else(invalid)?
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| s.chars().take(80).collect::<String>())
                .filter(|s| seen.insert(s.clone()))
                .collect::<Vec<_>>();
            topic["keywords"] = json!(words);
        }
    }
    Ok(config)
}

#[derive(Deserialize)]
pub(super) struct Revision {
    revision: i32,
    configuration: Value,
}

async fn update_configuration(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path((key, id)): Path<(String, Uuid)>,
    input: Result<Json<Revision>, JsonRejection>,
) -> Result<Json<Dataset>, ApiError> {
    let mechanism = match key.as_str() {
        "topic-classification" => "topic_classification",
        "planner" | "memory_extraction" => key.as_str(),
        _ => return Err(ApiError::new(StatusCode::NOT_FOUND, "Not Found")),
    };
    let Json(input) = input.map_err(|_| invalid())?;
    let config = validated_config(mechanism, input.configuration)?;
    save(
        &state,
        &actor,
        &headers,
        mechanism,
        id,
        input.revision,
        None,
        Some(config),
    )
    .await
}

#[derive(Deserialize)]
struct Changes {
    revision: i32,
    name: String,
    #[serde(default)]
    description: String,
    purpose: Option<String>,
    prompt_suffix: Option<String>,
    #[serde(skip)]
    suffix_present: bool,
    #[serde(default = "empty")]
    parameters: Value,
    configuration: Option<Value>,
}

fn empty() -> Value {
    json!({})
}

pub(super) async fn update(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path((mechanism, id)): Path<(String, Uuid)>,
    input: Result<Json<Value>, JsonRejection>,
) -> Result<Json<Dataset>, ApiError> {
    let Json(raw) = input.map_err(|_| invalid())?;
    let suffix_present = raw.get("prompt_suffix").is_some();
    if raw.get("purpose").is_some_and(Value::is_null) {
        return Err(invalid());
    }
    let mut data: Changes = serde_json::from_value(raw).map_err(|_| invalid())?;
    if !valid_name(&data.name, 300)
        || data.description.chars().count() > 10000
        || data.description.contains('\0')
        || data
            .purpose
            .as_deref()
            .is_some_and(|p| !matches!(p, "work" | "validation" | "holdout"))
        || data
            .prompt_suffix
            .as_ref()
            .is_some_and(|s| s.chars().count() > 50000 || s.contains('\0'))
    {
        return Err(invalid());
    }
    data.suffix_present = suffix_present && mechanism.ends_with("_executor");
    data.parameters = parameters(&mechanism, data.parameters)?;
    let config = data
        .configuration
        .take()
        .map(|value| validated_config(&mechanism, value))
        .transpose()?;
    save(
        &state,
        &actor,
        &headers,
        &mechanism,
        id,
        data.revision,
        Some(data),
        config,
    )
    .await
}

async fn save(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    mechanism: &str,
    id: Uuid,
    revision: i32,
    changes: Option<Changes>,
    config: Option<Value>,
) -> Result<Json<Dataset>, ApiError> {
    if revision < 1 {
        return Err(invalid());
    }
    let mut tx = access(state, actor, headers, mechanism, true).await?;
    let (_, current) = super::store::lock_dataset(&mut tx, mechanism, id, false)
        .await?
        .ok_or_else(|| missing_dataset(headers))?;
    if current != revision {
        return Err(revision_conflict(headers));
    }
    let mut patch = super::store::DatasetPatch {
        configuration: config.as_ref(),
        ..Default::default()
    };
    if let Some(data) = &changes {
        patch.name = Some(data.name.trim());
        patch.description = Some(data.description.trim());
        patch.purpose = data.purpose.as_deref();
        patch.suffix = data.suffix_present.then(|| data.prompt_suffix.as_deref().map(str::trim));
        patch.parameters = Some(&data.parameters);
    }
    let mut row = patch.save(&mut tx, id, Some(actor.user.id)).await?;
    configuration::resolve(&mut tx, mechanism, &mut row.configuration, &mut None).await?;
    crate::core::events::Fact::LabDatasetUpdated
        .commit_if(tx, row.revision != revision)
        .await?;
    Ok(Json(row))
}

pub(super) fn revision_conflict(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::CONFLICT,
        localized(
            headers,
            [
                "This item was modified by another user. Reload it before saving",
                "Cet élément a été modifié par un autre utilisateur. Rechargez-le avant d’enregistrer",
                "此项已被其他用户修改，请重新加载后再保存",
            ],
        ),
    )
}
