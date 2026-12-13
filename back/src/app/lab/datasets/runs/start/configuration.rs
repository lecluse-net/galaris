//! Freeze the benchmark inputs before the scheduler can claim them.
use super::super::rejudge;
use crate::{
    app::{
        lab::{
            datasets::{configuration, create::invalid, edit, preview},
            mcp::REGISTRY,
        },
        llm::profile_selection::normalized_profile_effort,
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

pub(in crate::app::lab) async fn current(db: &mut PgConnection) -> Result<Option<i32>, ApiError> {
    let value = sqlx::query_scalar::<_, Option<String>>(
        "SELECT value FROM public.params WHERE name='llm_profile_id' FOR SHARE",
    )
    .fetch_optional(db)
    .await?
    .flatten();
    Ok(value.and_then(|s| s.trim().parse().ok()))
}

/// The Lab judge uses the high tier even if an explicit judge model was
/// selected. Keep its reasoning setting independent of the model override.
pub(in crate::app::lab) async fn profile(
    db: &mut PgConnection,
) -> Result<(Option<i32>, Value), ApiError> {
    let active = current(db).await?;
    let (model, effort) = sqlx::query_as::<_, (Option<i32>, Option<String>)>(
        "SELECT text_high_llm_id,text_high_reasoning_effort FROM public.llm_profiles
         WHERE id=$1 FOR SHARE",
    )
    .bind(active)
    .fetch_optional(db)
    .await?
    .unwrap_or_default();
    Ok((model, json!(normalized_profile_effort(effort.as_deref()))))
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
        let Some(profile) = sqlx::query_scalar::<_, Option<i32>>(
            "SELECT profile_id FROM public.agents WHERE id=$1 AND deleted_at IS NULL FOR SHARE",
        )
        .bind(agent)
        .fetch_optional(&mut *db)
        .await?
        else {
            return Ok(None);
        };
        profile
    } else {
        None
    };
    // An explicit profile with an unset tier never borrows the current tier.
    let profile = match selected {
        Some(profile) => Some(profile),
        None => current(db).await?,
    };
    let effort = sqlx::query_scalar::<_, Option<String>>(
        "SELECT CASE $2::text WHEN 'low' THEN text_low_reasoning_effort
                  WHEN 'ultra_low' THEN text_ultra_low_reasoning_effort
                  ELSE text_high_reasoning_effort END
         FROM public.llm_profiles WHERE id=$1 FOR SHARE",
    )
    .bind(profile)
    .bind(tier)
    .fetch_optional(db)
    .await?
    .flatten();
    Ok(normalized_profile_effort(effort.as_deref()))
}

pub(in crate::app::lab) async fn generation_model(db: &mut PgConnection) -> Result<Option<i32>, ApiError> {
    let active = current(db).await?;
    Ok(sqlx::query_scalar::<_, Option<i32>>(
        "SELECT text_ultra_low_llm_id FROM public.llm_profiles WHERE id=$1 FOR SHARE",
    )
    .bind(active)
    .fetch_optional(db)
    .await?
    .flatten())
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
    let descriptor = REGISTRY
        .iter()
        .find(|item| item["key"] == mechanism)
        .ok_or_else(invalid)?;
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
mod tests;
