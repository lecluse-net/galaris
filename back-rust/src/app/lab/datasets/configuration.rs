use crate::core::{http::ApiError, params};
use serde_json::{Value, json};
use sqlx::PgConnection;

const PLANNER: &str = "ai.planner-system-prompt";
const MEMORY: &str = "ai.memory-extraction-system-prompt";
const CONTINUITY: &str = "ai.topic-continuity-system-prompt";
const RESOLUTION: &str = "ai.topic-resolution-system-prompt";

pub(super) async fn defaults(db: &mut PgConnection, mechanism: &str) -> Result<Value, ApiError> {
    let keys: &[&str] = match mechanism {
        "planner" => &[PLANNER],
        "memory_extraction" => &[MEMORY],
        "topic_classification" => &[CONTINUITY, RESOLUTION],
        _ => return Err(ApiError::internal()),
    };
    let stored = params::stored_values_in(db, keys).await?;
    let prompt = |key: &str| {
        stored
            .get(key)
            .and_then(Option::as_deref)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| params::prompt_default(key).map(str::trim))
            .ok_or_else(ApiError::internal)
    };
    let mut config = if mechanism == "topic_classification" {
        json!({"prompts":{"continuity_system_prompt":prompt(CONTINUITY)?,
                         "resolution_system_prompt":prompt(RESOLUTION)?}})
    } else {
        json!({"system_prompt":prompt(keys[0])?})
    };
    normalize(mechanism, &mut config)?;
    Ok(config)
}

pub(super) async fn resolve(
    db: &mut PgConnection,
    mechanism: &str,
    config: &mut Value,
    fallback: &mut Option<Value>,
) -> Result<(), ApiError> {
    if !matches!(
        mechanism,
        "planner" | "memory_extraction" | "topic_classification"
    ) {
        return Ok(());
    }
    if config.as_object().is_some_and(|o| !o.is_empty()) {
        return normalize(mechanism, config);
    }
    if fallback.is_none() {
        *fallback = Some(defaults(db, mechanism).await?);
    }
    *config = fallback.as_ref().ok_or_else(ApiError::internal)?.clone();
    Ok(())
}

// The database contains validated configurations. Restore omitted model
// defaults for older records without mixing in today's production prompts.
pub(super) fn normalize(mechanism: &str, config: &mut Value) -> Result<(), ApiError> {
    let schema = match mechanism {
        "planner" => "galaris.planner-lab-configuration",
        "memory_extraction" => "galaris.memory-extraction-lab-configuration",
        "topic_classification" => "galaris.topic-lab-configuration/v1",
        _ => return Err(ApiError::internal()),
    };
    let fields = config.as_object_mut().ok_or_else(ApiError::internal)?;
    if fields
        .entry("schema")
        .or_insert_with(|| json!(schema))
        .as_str()
        != Some(schema)
    {
        return Err(ApiError::internal());
    }
    if mechanism == "topic_classification" {
        let prompts = fields.get_mut("prompts").ok_or_else(ApiError::internal)?;
        for key in ["continuity_system_prompt", "resolution_system_prompt"] {
            trim_prompt(prompts.get_mut(key).ok_or_else(ApiError::internal)?)?;
        }
        let topics = fields
            .entry("topics")
            .or_insert_with(|| json!([]))
            .as_array_mut()
            .ok_or_else(ApiError::internal)?;
        for topic in topics {
            let topic = topic.as_object_mut().ok_or_else(ApiError::internal)?;
            topic.entry("description").or_insert_with(|| json!(""));
            topic.entry("keywords").or_insert_with(|| json!([]));
        }
        fields.entry("window_messages").or_insert(json!(10));
        fields.entry("context_characters").or_insert(json!(12000));
        fields.entry("continuity_threshold").or_insert(json!(0.55));
        let prior = fields
            .entry("prior")
            .or_insert_with(|| json!({}))
            .as_object_mut()
            .ok_or_else(ApiError::internal)?;
        prior
            .entry("version")
            .or_insert(json!("topic-continuity-prior:v1-heuristic"));
        prior.entry("beta_0").or_insert(json!(2.5));
        prior.entry("beta_absolute").or_insert(json!(0.75));
        prior.entry("beta_relative").or_insert(json!(0.6));
        prior
            .entry("absolute_scale_seconds")
            .or_insert(json!(300.0));
        prior.entry("fallback_probability").or_insert(json!(0.75));
    } else {
        trim_prompt(
            fields
                .get_mut("system_prompt")
                .ok_or_else(ApiError::internal)?,
        )?;
        if mechanism == "memory_extraction" {
            fields.entry("language_instruction").or_insert(json!(""));
            fields.entry("ranking_limit").or_insert(json!(10));
            fields.entry("title_weight").or_insert(json!(3.0));
            fields.entry("content_weight").or_insert(json!(1.0));
            fields.entry("output_attempts").or_insert(json!(2));
        }
    }
    Ok(())
}

fn trim_prompt(value: &mut Value) -> Result<(), ApiError> {
    let text = value
        .as_str()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .ok_or_else(ApiError::internal)?;
    *value = json!(text);
    Ok(())
}
