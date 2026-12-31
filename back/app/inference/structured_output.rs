use std::{collections::BTreeMap, sync::LazyLock};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::contracts::{InferenceError, InferenceRequest};
#[cfg(test)]
use super::contracts::Output;
use super::decision::DecisionQuestions;
use super::facade::OutputViolation;

const DECISION: &str = "galaris.decision.selection/v1";
const WORK_DISPATCH: &str = "galaris.dispatcher.active/v5";
pub(crate) const DOCUMENT_SUMMARY: &str = "galaris.document.generated-summary/v2";
const SCHEMAS: &str = include_str!(concat!(env!("OUT_DIR"), "/schemas.json"));
const SHAPE_ERROR: InferenceError =
    InferenceError::InvalidOutput("The structured result does not match its contract.");

struct Contract {
    schema: Value,
    validator: jsonschema::Validator,
}

// These JSON Schemas come from the versioned Python registrations. A changed
// contract must get a new version while durable requests keep their old schema.
static CONTRACTS: LazyLock<BTreeMap<String, Contract>> = LazyLock::new(|| {
    serde_json::from_str::<BTreeMap<String, Value>>(SCHEMAS)
        .expect("registered output schemas are JSON")
        .into_iter()
        .map(|(key, schema)| {
            let validator =
                jsonschema::validator_for(&schema).expect("registered output schema is valid");
            (key, Contract { schema, validator })
        })
        .collect()
});

// Preserve the registered schema for in-flight requests. For a Work without
// a Chat recipient, narrow both the provider's choices and result validation.
static UNATTENDED_DISPATCH: LazyLock<Contract> = LazyLock::new(|| {
    let mut schema = CONTRACTS[WORK_DISPATCH].schema.clone();
    let properties = &mut schema["properties"];
    properties["organization"]["enum"] = json!(["direct", "tracked"]);
    properties["clarification_questions"]["maxItems"] = json!(0);
    let validator = jsonschema::validator_for(&schema).expect("valid unattended Work choices");
    Contract { schema, validator }
});

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum StructuredMode {
    #[default]
    Tool,
    Prompted,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct StructuredOutputSpec {
    pub contract: String,
    pub json_schema: Value,
    #[serde(default)]
    pub mode: StructuredMode,
    #[serde(default)]
    pub context: Map<String, Value>,
}

impl StructuredOutputSpec {
    pub fn specification(
        contract: &str,
        mode: StructuredMode,
        context: Map<String, Value>,
    ) -> Result<Self, InferenceError> {
        let (key, definition) = definition(contract)?;
        Ok(Self {
            contract: key.to_owned(),
            json_schema: definition.schema.clone(),
            mode,
            context,
        })
    }

    pub fn resolve(&self) -> Result<ResolvedOutput, InferenceError> {
        let (key, mut definition) = definition(&self.contract)?;
        if self.json_schema != definition.schema {
            return Err(InferenceError::InvalidRequest(
                "The registered inference output schema changed.",
            ));
        }
        let choices = if key == DECISION {
            Some(parse_choices(&self.context)?)
        } else if key == WORK_DISPATCH
            && self.context.len() == 1
            && self.context.get("allow_clarification") == Some(&Value::Bool(false))
        {
            definition = &UNATTENDED_DISPATCH;
            None
        } else {
            if !self.context.is_empty() {
                return Err(InferenceError::InvalidRequest(
                    "This inference output contract does not accept validation context.",
                ));
            }
            None
        };
        Ok(ResolvedOutput {
            key,
            definition,
            mode: self.mode,
            choices,
        })
    }
}

fn definition(contract: &str) -> Result<(&'static str, &'static Contract), InferenceError> {
    CONTRACTS
        .get_key_value(contract)
        .map(|(key, definition)| (key.as_str(), definition))
        .ok_or(InferenceError::InvalidRequest(
            "The inference output contract is unknown.",
        ))
}

pub(crate) struct ResolvedOutput {
    key: &'static str,
    definition: &'static Contract,
    mode: StructuredMode,
    choices: Option<DecisionQuestions>,
}

impl ResolvedOutput {
    pub fn key(&self) -> &'static str {
        self.key
    }

    pub fn mode(&self) -> StructuredMode {
        self.mode
    }

    pub fn prepare_driver_request(&self, request: &mut InferenceRequest) {
        use super::preparation::PromptBuilder;
        crate::modules::Prompts::structured(request, self.key, self.mode, &self.definition.schema);
    }

    #[cfg(test)]
    pub fn validate(&self, value: Value) -> Result<Value, InferenceError> {
        self.validate_with_feedback(value)
            .map_err(|rejection| rejection.error)
    }

    pub(super) fn validate_with_feedback(
        &self,
        mut value: Value,
    ) -> Result<Value, OutputViolation> {
        let Some(object) = value.as_object_mut() else {
            return Err(OutputViolation::schema(&self.definition.validator, &value));
        };
        apply_defaults(object, &self.definition.schema);
        self.normalize(object);
        if !self.definition.validator.is_valid(&value) {
            return Err(OutputViolation::schema(&self.definition.validator, &value));
        }
        if let Some(choices) = &self.choices {
            validate_choices(choices, &value["selections"])?;
        }
        Ok(value)
    }

    fn normalize(&self, object: &mut Map<String, Value>) {
        if self.key.starts_with("galaris.dispatcher.") {
            // Pydantic's dispatcher models discard extra fields and apply the
            // application's supported-language policy before string validation.
            let properties = &self.definition.schema["properties"];
            object.retain(|name, _| properties.get(name).is_some());
            // Recover only an exact member of this version's closed vocabulary.
            // A justification or a combination such as "EXEC or PLAN" is not
            // a choice. The domain still checks the authorized choice pairs.
            for key in ["route", "effort", "organization"] {
                if let Some(raw) = object.get(key).and_then(Value::as_str)
                    && let Some(values) = properties[key]["enum"].as_array()
                    && let Some(canonical) = values.iter().find(|value| {
                        value
                            .as_str()
                            .is_some_and(|s| s.eq_ignore_ascii_case(raw.trim()))
                    })
                {
                    object.insert(key.into(), canonical.clone());
                }
            }
            let language = object
                .get("language")
                .and_then(Value::as_str)
                .map(|language| language.trim().to_lowercase());
            let supported = language
                .as_deref()
                .filter(|language| matches!(*language, "en" | "fr" | "zh"))
                .unwrap_or("en");
            object.insert("language".to_owned(), json!(supported));
            coerce_boolean(object, "requires_action");
        }
        match self.key {
            DOCUMENT_SUMMARY | "galaris.document.generated-summary/v1" => {
                object.retain(|name, _| name == "description")
            }
            WORK_DISPATCH => {
                let questions =
                    if object.get("organization").and_then(Value::as_str) == Some("clarify") {
                        match object.remove("clarification_questions") {
                            Some(Value::String(question)) if !question.trim().is_empty() => {
                                json!([question.trim()])
                            }
                            Some(Value::Array(entries)) => {
                                Value::Array(entries.into_iter().filter(Value::is_string).collect())
                            }
                            _ => json!([]),
                        }
                    } else {
                        json!([])
                    };
                object.insert("clarification_questions".into(), questions);
            }
            "galaris.contact.owner/v1" | "galaris.contact.owner/v2" => {
                insert_default(object, "evidence_quotes", json!([]))
            }
            "galaris.conversation.process-inputs/v1" | "galaris.conversation.process-inputs/v2" => {
                coerce_boolean(object, "launch_requested");
                insert_default(object, "values", json!({}));
                insert_default(object, "searches", json!([]));
                insert_default(object, "null_evidence", json!({}));
            }
            "galaris.conversation.process-launch-plan/v1" => {
                let schema = &self.definition.schema["$defs"]["ProcessLaunch"];
                if let Some(launches) = object.get_mut("launches").and_then(Value::as_array_mut) {
                    for launch in launches.iter_mut().filter_map(Value::as_object_mut) {
                        apply_defaults(launch, schema);
                        coerce_boolean(launch, "typed_values");
                        insert_default(launch, "input", json!({}));
                        if launch.get("start_event_id").is_some_and(Value::is_null) {
                            launch.remove("start_event_id");
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

fn apply_defaults(object: &mut Map<String, Value>, schema: &Value) {
    for (field, property_schema) in schema["properties"].as_object().into_iter().flatten() {
        if let Some(default) = property_schema.get("default") {
            insert_default(object, field, default.clone());
        }
    }
}

fn insert_default(object: &mut Map<String, Value>, field: &str, value: Value) {
    object.entry(field).or_insert(value);
}

fn coerce_boolean(object: &mut Map<String, Value>, field: &str) {
    let Some(value) = object.get_mut(field) else {
        return;
    };
    let boolean = match (&*value, value.as_f64()) {
        (_, Some(1.0)) => Some(true),
        (_, Some(0.0)) => Some(false),
        (Value::String(raw), _) => match raw.to_ascii_lowercase().as_str() {
            "1" | "true" | "t" | "on" | "yes" | "y" => Some(true),
            "0" | "false" | "f" | "off" | "no" | "n" => Some(false),
            _ => None,
        },
        _ => None,
    };
    if let Some(boolean) = boolean {
        *value = Value::Bool(boolean);
    }
}

fn parse_choices(context: &Map<String, Value>) -> Result<DecisionQuestions, InferenceError> {
    let error = InferenceError::InvalidRequest("Invalid decision output validation context.");
    let choices: DecisionQuestions =
        serde_json::from_value(Value::Object(context.clone())).map_err(|_| error)?;
    if choices
        .values()
        .any(|question| question.validate().is_err())
    {
        return Err(error);
    }
    Ok(choices)
}

fn validate_choices(
    questions: &DecisionQuestions,
    selections: &Value,
) -> Result<(), InferenceError> {
    let selections = selections.as_object().ok_or(SHAPE_ERROR)?;
    if selections.len() != questions.len()
        || questions.keys().any(|key| !selections.contains_key(key))
    {
        return Err(InferenceError::InvalidOutput(
            "Decision response questions do not match the request.",
        ));
    }
    if questions.iter().any(|(key, question)| {
        selections[key]
            .as_str()
            .is_none_or(|value| !question.allows(value))
    }) {
        return Err(InferenceError::InvalidOutput(
            "Decision response selected an unavailable option.",
        ));
    }
    Ok(())
}

#[cfg(test)]
#[path = "tests/structured_output/mod.rs"]
mod tests;
