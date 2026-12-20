//! Promote a draft only after validating both sides of the editor contract.
use super::{
    access,
    cases::{Case, lock_dataset, missing},
    create::{invalid, valid_name},
    edit::parameters,
};
use crate::core::{
    http::{ApiError, AppState},
    user::Actor,
};
use axum::{
    Json,
    extract::{Path, State, rejection::JsonRejection},
    http::HeaderMap,
};
use serde::{Deserialize, Deserializer};
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::LazyLock};
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Update {
    name: Option<String>,
    revision: i32,
    input_data: Input,
    expected_output: Value,
    #[serde(default, deserialize_with = "categories")]
    categories: Option<Vec<String>>,
}

fn categories<'de, D: Deserializer<'de>>(input: D) -> Result<Option<Vec<String>>, D::Error> {
    Vec::<String>::deserialize(input).map(Some)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::app::lab) struct Input {
    variable_value: Value,
    #[serde(default)]
    context: serde_json::Map<String, Value>,
}

struct Contract {
    variable: jsonschema::Validator,
    context: jsonschema::Validator,
    output: jsonschema::Validator,
}

static CONTRACTS: LazyLock<BTreeMap<&'static str, Contract>> = LazyLock::new(|| {
    crate::app::lab::catalogue::REGISTRY
        .iter()
        .filter_map(|definition| {
            let key = definition["key"].as_str()?;
            let contract = &definition["contract"];
            Some((
                key,
                Contract {
                    variable: jsonschema::validator_for(&contract["variable_schema"])
                        .expect("Lab variable schema"),
                    context: jsonschema::validator_for(&contract["context_schema"])
                        .expect("Lab context schema"),
                    output: jsonschema::validator_for(&definition["algorithm"]["output_schema"])
                        .expect("Lab output schema"),
                },
            ))
        })
        .collect()
});

pub(super) fn valid_dossier(variable: &Value) -> bool {
    variable.as_object().is_some_and(|v| {
        !v.is_empty()
            && v.keys().all(|k| {
                matches!(
                    k.as_str(),
                    "selected_work"
                        | "related_work_items"
                        | "attempts"
                        | "llm_calls"
                        | "process_runs"
                        | "deterministic_signals"
                        | "evidence_notes"
                )
            })
    })
}

pub(super) fn valid_fields(key: &str, variable: &Value, context: &Value) -> bool {
    CONTRACTS
        .get(key)
        .is_some_and(|c| c.variable.is_valid(variable) && c.context.is_valid(context))
}

pub(in crate::app::lab) fn validate(
    mechanism: &str,
    input: Input,
    output: Value,
    shared: &Value,
) -> Result<(Value, Value), ApiError> {
    validate_input(mechanism, input, output, shared, false)
}

// Lab stores examples, including historic tool selections. Normalize with the
// planner contract without consulting today's mounted tools. check_plan applies
// the database limits inside the write transaction.
fn planner_oracle(output: Value) -> Result<Value, ApiError> {
    use crate::app::dispatch::plan::{Plan, PlanLimits, PlanResultRequirements};

    let mut catalog = std::collections::BTreeSet::new();
    let mut pending = vec![&output];
    while let Some(node) = pending.pop() {
        if !node.is_object() {
            return Err(invalid());
        }
        for step in node["steps"].as_array().into_iter().flatten() {
            pending.push(step);
            for tools in [&step["tools"], &step["collection"]["inventory_tools"]] {
                if let Some(names) = tools.as_array() {
                    catalog.extend(names.iter().filter_map(Value::as_str).map(str::to_owned));
                }
            }
        }
    }
    let version = output["tool_catalog_version"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    let plan = Plan::from_output(
        output,
        PlanLimits {
            max_depth: usize::MAX,
            max_leaves: usize::MAX,
            parent_depth: 0,
        },
        &catalog,
        &version,
        PlanResultRequirements::default(),
    )
    .map_err(|_| invalid())?;
    Ok(json!(plan))
}

// A recorded text prompt cannot supply every structured context field.
// Only draft imports may omit those fields. Validate the oracle in both paths.
pub(in crate::app::lab) fn validate_input(
    mechanism: &str,
    input: Input,
    output: Value,
    shared: &Value,
    partial_draft: bool,
) -> Result<(Value, Value), ApiError> {
    let variable = input.variable_value;
    let context = Value::Object(input.context);
    let mut output = validate_output(mechanism, output)?;
    if !(partial_draft && matches!(mechanism, "planner" | "goal_tracking" | "voice_executor")) {
        validate_variable(mechanism, &variable, &context)?;
    }
    match mechanism {
        "memory_extraction" => memory::check(&variable, &context, shared, &mut output)?,
        "topic_classification"
            if output["topics"].as_array().map(Vec::len) != variable.as_array().map(Vec::len) =>
        {
            return Err(invalid());
        }
        _ => {}
    }
    Ok((json!({"variable_value":variable,"context":context}), output))
}

pub(super) fn validate_variable(
    mechanism: &str,
    variable: &Value,
    context: &Value,
) -> Result<(), ApiError> {
    if !valid_fields(mechanism, variable, context) {
        return Err(invalid());
    }
    match mechanism {
        "topic_classification" => valid_topic(variable, context),
        "work_analysis" if !valid_dossier(variable) => Err(invalid()),
        "dispatcher" | "planner" | "work_executor" | "conversation_executor" | "voice_executor"
            if variable.as_str().is_none_or(|s| s.trim().is_empty()) =>
        {
            Err(invalid())
        }
        _ => Ok(()),
    }
}

// Restoring the original output does not grade it against the current dataset.
pub(in crate::app::lab) fn validate_output(mechanism: &str, mut output: Value) -> Result<Value, ApiError> {
    let contract = CONTRACTS.get(mechanism).ok_or_else(invalid)?;
    match mechanism {
        "work_analysis" | "outcome_reflection" | "memory_extraction" => {
            models::normalize(mechanism, &mut output)?;
        }
        "planner" => output = planner_oracle(output)?,
        "work_executor" | "conversation_executor" | "voice_executor" => {
            static CHECKS: LazyLock<jsonschema::Validator> = LazyLock::new(|| {
                let contract: Value = serde_json::from_str(include_str!("outcome_checks.json"))
                    .expect("Lab executor oracle");
                jsonschema::validator_for(&contract).expect("Lab outcome checks")
            });
            if output
                .get("outcome_checks")
                .is_some_and(|v| !CHECKS.is_valid(v))
            {
                return Err(invalid());
            }
        }
        "dispatcher" => {
            let fields = output.as_object_mut().ok_or_else(invalid)?;
            fields.retain(|key, _| {
                matches!(
                    key.as_str(),
                    "reasoning"
                        | "route"
                        | "effort"
                        | "language"
                        | "organization"
                        | "clarification_questions"
                )
            });
            fields.entry("reasoning").or_insert(json!(""));
            fields.entry("language").or_insert(json!("en"));
            fields.entry("organization").or_insert(Value::Null);
            fields.entry("clarification_questions").or_insert(json!([]));
        }
        "topic_classification" => {
            let topics = output
                .get_mut("topics")
                .and_then(Value::as_array_mut)
                .ok_or_else(invalid)?;
            for topic in topics {
                if let Some(title) = topic.as_str() {
                    if title.trim().is_empty() {
                        return Err(invalid());
                    }
                    *topic = json!(title.trim());
                }
            }
        }
        "goal_tracking" => {
            // Old captures used PAUSE and REVIEW before the two-state decision.
            let action = match output["action"].as_str() {
                Some("PAUSE" | "REVIEW") => "CONTINUE",
                Some(action) => action,
                _ => return Err(invalid()),
            };
            output = json!({"action":action});
        }
        _ => return Err(invalid()),
    }
    if !(mechanism.ends_with("_executor") && output.is_array())
        && !contract.output.is_valid(&output)
    {
        return Err(invalid());
    }
    Ok(output)
}

pub(super) async fn update(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path((mechanism, id)): Path<(String, String)>,
    body: Result<Json<Update>, JsonRejection>,
) -> Result<Json<Case>, ApiError> {
    let mut tx = access(&state, &actor, &headers, &mechanism, true).await?;
    let id = Uuid::parse_str(&id).map_err(|_| invalid())?;
    let Json(mut data) = body.map_err(|_| invalid())?;
    if data.revision < 1 || data.name.as_ref().is_some_and(|s| !valid_name(s, 400)) {
        return Err(invalid());
    }
    if let Some(items) = &mut data.categories {
        if items.len() > 8
            || items.iter().any(|key| {
                !matches!(
                    key.as_str(),
                    "nominal"
                        | "ambiguity"
                        | "incomplete"
                        | "multilingual"
                        | "robustness"
                        | "security"
                        | "incident"
                        | "alternative"
                )
            })
        {
            return Err(invalid());
        }
        let mut seen = std::collections::HashSet::new();
        items.retain(|name| seen.insert(name.clone()));
    }
    let dataset = lock_dataset(&mut tx, &mechanism, id, &headers).await?;
    let current = super::store::lock_edit_case(&mut tx, id, &mechanism, Some(dataset), false)
        .await?
        .ok_or_else(|| missing(&headers))?;
    let revision = current.revision;
    if data.revision != revision {
        return Err(super::edit::revision_conflict(&headers));
    }
    let shared = parameters(&mechanism, current.parameters)?;
    let (input, output) = validate(&mechanism, data.input_data, data.expected_output, &shared)?;
    check_plan(&mut tx, &mechanism, &output).await?;
    let saved = super::store::CasePatch {
        name: data.name.as_deref().map(str::trim),
        categories: data.categories.map(|v| json!(v)),
        input: Some(input),
        output: Some(output),
        readiness: Some("ready"),
        ..Default::default()
    }
    .save(&mut tx, id, Some(actor.user.id))
    .await?;
    crate::core::events::Fact::LabCaseUpdated
        .commit_if(tx, saved.revision != revision)
        .await?;
    Ok(Json(saved))
}

#[cfg(test)]
#[test]
fn executor_evidence_cannot_promote_an_invalid_tool_oracle() {
    for mechanism in ["conversation_executor", "voice_executor", "work_executor"] {
        let input =
            || serde_json::from_value(json!({"variable_value":"Check the agenda"})).unwrap();
        let valid = json!({"outcome_checks":{"required_calls":[{"tool":"calendar_list"}],"max_tool_calls":1}});
        assert!(
            validate(mechanism, input(), valid.clone(), &Value::Null).is_ok(),
            "{mechanism}"
        );
        for invalid in [
            json!({"required_calls":[{"tool":""}]}),
            json!({"max_tool_calls":-1}),
            json!({"ordered_calls":"false"}),
        ] {
            assert!(
                validate(
                    mechanism,
                    input(),
                    json!({"outcome_checks":invalid}),
                    &Value::Null
                )
                .is_err()
            );
        }
    }
}

pub(in crate::app::lab) mod memory;
mod models;
mod topic_files;

pub(super) fn valid_topic(variable: &Value, context: &Value) -> Result<(), ApiError> {
    let texts = variable.as_array().ok_or_else(invalid)?;
    if texts.is_empty()
        || texts.len() > 500
        || texts
            .iter()
            .any(|v| v.as_str().is_none_or(|s| s.trim().is_empty()))
    {
        return Err(invalid());
    }
    if let Some(metadata) = context["message_context"].as_array()
        && !metadata.is_empty()
    {
        if metadata.len() != texts.len() {
            return Err(invalid());
        }
        for message in metadata {
            topic_files::validate(message)?;
            for (field, v) in message.as_object().ok_or_else(invalid)? {
                let valid = match field.as_str() {
                    "time" | "id" | "sender" | "role" => true,
                    "messenger_message_id"
                    | "sender_id"
                    | "sender_contact_id"
                    | "recipient_id"
                    | "room_id" => {
                        v.is_null() || v.as_str().is_some_and(|s| Uuid::parse_str(s).is_ok())
                    }
                    "service_id" | "sender_agent_id" => v.is_null() || v.is_i64(),
                    "timestamp" => v.is_i64(),
                    "sender_is_ai" => v.is_boolean(),
                    "sender_contact_label" | "reply_to_external_id" => v.is_null() || v.is_string(),
                    "external_message_id"
                    | "platform"
                    | "service_code"
                    | "sender_external_id"
                    | "sender_display_name"
                    | "recipient_external_id"
                    | "room_external_id"
                    | "room_kind" => v.is_string(),
                    "file_ids" | "attachments" => true,
                    "resource_uris" => v
                        .as_array()
                        .is_some_and(|items| items.iter().all(Value::is_string)),
                    _ => false,
                };
                if !valid {
                    return Err(invalid());
                }
            }
        }
    }
    if let Some(topic) = context["initial_topic"].as_object() {
        if topic
            .keys()
            .any(|k| !matches!(k.as_str(), "title" | "description" | "keywords"))
            || topic
                .get("title")
                .and_then(Value::as_str)
                .is_none_or(|s| !(1..=500).contains(&s.chars().count()))
            || topic
                .get("description")
                .is_some_and(|v| v.as_str().is_none_or(|s| s.chars().count() > 4000))
            || topic.get("keywords").is_some_and(|v| {
                v.as_array()
                    .is_none_or(|items| items.len() > 20 || !items.iter().all(Value::is_string))
            })
        {
            return Err(invalid());
        }
    }

    Ok(())
}
pub(in crate::app::lab) async fn check_plan(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    key: &str,
    output: &Value,
) -> Result<(), ApiError> {
    check_plans(tx, key, &[output]).await
}

fn requires_steps(output: &Value) -> bool {
    output["clarification_questions"].as_array().is_none_or(Vec::is_empty)
}

pub(super) async fn check_plans(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    key: &str,
    outputs: &[&Value],
) -> Result<(), ApiError> {
    if key != "planner" || !outputs.iter().any(|output| requires_steps(output)) {
        return Ok(());
    }
    // One locked policy per publication. Each plan gets its own leaf budget.
    let limits = crate::core::params::lock_stored_values(
        tx,
        &["WORK_PLAN_MAX_DEPTH", "WORK_PLAN_MAX_LEAVES"],
    )
    .await?;
    let limit = |name: &str, default| match limits.get(name) {
        None => Ok(default),
        Some(value) => value.as_deref().ok_or_else(invalid)?.trim()
            .parse::<usize>().map_err(|_| invalid()),
    };
    let depth = limit("WORK_PLAN_MAX_DEPTH", 3)?;
    let leaves = limit("WORK_PLAN_MAX_LEAVES", 200)?;
    for output in outputs {
        if requires_steps(output) {
            check_steps(output, depth, leaves)?;
        }
    }
    Ok(())
}

fn check_steps(output: &Value, depth: usize, mut leaves: usize) -> Result<(), ApiError> {
    let mut trailing = false;
    let mut pending = vec![(&output["steps"], 1usize)];
    while let Some((steps, level)) = pending.pop() {
        for step in steps.as_array().ok_or_else(invalid)? {
            if level == 1 {
                if trailing && step["run_after_failure"] != true {
                    return Err(invalid());
                }
                trailing = step["run_after_failure"] == true;
            }
            if level + usize::from(!step["collection"].is_null()) > depth {
                return Err(invalid());
            }
            if step["steps"].as_array().is_some_and(|v| !v.is_empty()) {
                pending.push((&step["steps"], level + 1));
            } else {
                leaves = leaves.checked_sub(1).ok_or_else(invalid)?;
            }
        }
    }
    Ok(())
}
