//! Freeze the benchmark inputs before the scheduler can claim them.
use super::super::rejudge;
use crate::{
    app::{
        lab::{
            datasets::{configuration, create::invalid, edit, preview},
            catalogue,
        },
        llm::profile_selection::{lock_current_profile_id, lock_tier},
    },
    core::http::ApiError,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, Postgres, Transaction};

/// The dedicated dispatcher route retains the persisted run format v1.
/// The semantic rubric carries its own independently versioned criteria.
pub(super) fn score_version(mechanism: &str) -> Option<&'static str> {
    if mechanism == "dispatcher" {
        Some("dispatcher-score:v1")
    } else {
        rejudge::rubric(mechanism).ok()?.get("version")?.as_str()
    }
}

/// The Lab judge uses the high tier even if an explicit judge model was
/// selected. Keep its reasoning setting independent of the model override.
pub(in crate::app::lab) async fn profile(
    db: &mut PgConnection,
) -> Result<(Option<i32>, Value), ApiError> {
    let active = lock_current_profile_id(db).await?;
    let (model, effort) = lock_tier(db, active, "high").await?;
    Ok((model, json!(effort)))
}

pub(super) async fn reasoning_effort(
    db: &mut PgConnection,
    mechanism: &str,
    agent: Option<i32>,
) -> Result<Option<String>, ApiError> {
    let tier = match mechanism {
        "dispatcher" => "low",
        "memory_extraction" | "topic_classification" => "ultra_low",
        key if score_version(key).is_some() => "high",
        _ => return Err(invalid()),
    };
    let agent = agent.filter(|_| mechanism == "dispatcher");
    let selected = if let Some(agent) = agent {
        let Some(profile) = crate::app::agent::lock_profile_in(db, agent, None).await? else {
            return Ok(None);
        };
        profile
    } else {
        None
    };
    // An explicit profile with an unset tier never borrows the current tier.
    let profile = match selected {
        Some(profile) => Some(profile),
        None => lock_current_profile_id(db).await?,
    };
    Ok(lock_tier(db, profile, tier).await?.1)
}

pub(in crate::app::lab) async fn generation_model(
    db: &mut PgConnection,
) -> Result<Option<i32>, ApiError> {
    let active = lock_current_profile_id(db).await?;
    Ok(lock_tier(db, active, "ultra_low").await?.0)
}

pub(in crate::app::lab) async fn snapshot(
    tx: &mut Transaction<'_, Postgres>,
    mechanism: &str,
    dataset: &Value,
) -> Result<Value, ApiError> {
    let mut result = common(mechanism, dataset)?;
    let config = &dataset["configuration"];
    match mechanism {
        "dispatcher" => {}
        "planner" | "memory_extraction" | "topic_classification" => {
            let (field, schema) = match mechanism {
                "planner" => (
                    "planner_configuration",
                    "galaris.planner-lab-benchmark-configuration",
                ),
                "memory_extraction" => (
                    "memory_extraction_configuration",
                    "galaris.memory-extraction-lab-benchmark-configuration",
                ),
                _ => (
                    "topic_configuration",
                    "galaris.topic-lab-benchmark-configuration/v1",
                ),
            };
            result["schema"] = json!(schema);
            result["dataset_id"] = dataset["id"].clone();
            result["dataset_revision"] = dataset["revision"].clone();
            result["dataset_name"] = dataset["name"].clone();
            result[field] = if config.as_object().is_some_and(|o| !o.is_empty()) {
                edit::validated_config(mechanism, config.clone())?
            } else {
                configuration::defaults(tx, mechanism).await?
            };
        }
        key if key.ends_with("_executor") => {
            let suffix = dataset["prompt_suffix"].as_str().map(str::to_owned);
            let source = if suffix.is_some() {
                "dataset"
            } else {
                "production_param_fallback"
            };
            let (suffix, policy) = preview::executor::settings(tx, key, suffix).await?;
            let digest = |text: &str| hex::encode(Sha256::digest(text.as_bytes()));
            result["executor"] = json!(key.trim_end_matches("_executor"));
            result["prompt_tree_schema"] = json!("galaris.system-prompt/v1");
            result["prompt_renderer"] = json!("markdown/v1");
            result["prompt_suffix_sha256"] = json!(digest(&suffix));
            result["prompt_suffix"] = Value::String(suffix);
            result["prompt_source"] = json!(source);
            result["prompt_dataset_id"] = dataset["id"].clone();
            result["prompt_dataset_revision"] = dataset["revision"].clone();
            result["prompt_dataset_name"] = dataset["name"].clone();
            result["conversation_action_policy_sha256"] = json!(digest(&policy));
            result["conversation_action_policy"] = Value::String(policy);
            result["resolved_at"] =
                json!(chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, false));
        }
        _ => {
            result["system_prompt"] = match config.get("system_prompt") {
                Some(prompt) => prompt.clone(),
                None => json!(preview::system(mechanism, config).ok_or_else(ApiError::internal)?),
            };
        }
    }
    Ok(result)
}

fn common(mechanism: &str, dataset: &Value) -> Result<Value, ApiError> {
    if dataset["mechanism"] != mechanism {
        return Err(invalid());
    }
    // The full registry retains Python's numeric representation (50.0 versus
    // 50), which participates in the cross-runtime corpus fingerprints.
    let descriptor = catalogue::mechanism(mechanism).ok_or_else(invalid)?;
    let parameters = edit::parameters(mechanism, dataset["parameters"].clone())?;
    let mut result = json!({
        "dataset_purpose": dataset["purpose"],
        "parameters": parameters,
        "contract": descriptor["contract"],
        "rubric": rejudge::rubric(mechanism)?
    });
    if mechanism == "dispatcher" {
        result["system_prompt"] = dataset["configuration"]["system_prompt"].clone();
    } else {
        result["algorithm"] = descriptor["algorithm"].clone();
    }
    // The editor rebases the embedded schema for validation. A run stores
    // the original WorkMemorySource descriptor as emitted by Pydantic.
    if mechanism == "memory_extraction" {
        let reference = result
            .pointer_mut(
                "/contract/variable_schema/oneOf/1/properties/work_trace/additionalProperties/$ref",
            )
            .ok_or_else(ApiError::internal)?;
        *reference = json!("#/$defs/JsonValue");
    }
    Ok(result)
}

#[cfg(test)]
#[path = "../../../tests/datasets/runs/start/configuration/mod.rs"]
mod tests;
