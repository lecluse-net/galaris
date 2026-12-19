//! Shared Mail, Contacts and Calendar connection parameter declarations.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

use serde::Deserialize;
use serde_json::{Map, Value, json};
use unicode_properties::{GeneralCategory, UnicodeGeneralCategory};

pub(super) type Object = Map<String, Value>;

#[derive(Deserialize)]
pub(super) struct Parameter {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    required: bool,
    default: String,
    #[serde(default)]
    options: Vec<String>,
    widget: Option<String>,
}

impl Parameter {
    fn description(&self, protocol: &str) -> String {
        format!(
            "services.connectionParamDescriptions.{protocol}.{}",
            self.name
        )
    }

    pub(super) fn definition(&self, protocol: &str, order: usize) -> Value {
        let name = &self.name;
        let mut definition = json!({
            "type": self.kind, "required": self.required, "default": self.default,
            "builtin": true, "order": order, "label": format!("services.connectionParamLabels.{name}"),
            "description": self.description(protocol),
            "options": self.options.iter().map(|option| json!({
                "value": option, "label": format!("services.connectionParamOptions.{protocol}.{name}.{option}"),
            })).collect::<Vec<_>>(),
        });
        if let Some(widget) = &self.widget {
            definition["widget"] = json!(widget);
        }
        definition
    }
}

#[derive(Deserialize)]
pub(super) struct Binding {
    pub role: String,
    pub legacy_parameter: String,
    #[serde(default)]
    pub login_label: bool,
    pub parameter: String,
    pub section: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct Protocol {
    pub parameters: Vec<Parameter>,
    pub bindings: Vec<Binding>,
}

#[derive(Deserialize)]
pub(super) struct Catalogue {
    pub mail: Protocol,
    pub calendar: Protocol,
    pub contact: Protocol,
}

pub(super) fn catalogue() -> Result<&'static Catalogue, String> {
    static SOURCE: OnceLock<Result<Catalogue, String>> = OnceLock::new();
    SOURCE
        .get_or_init(|| {
            serde_json::from_str(include_str!("protocol_parameters.json"))
                .map_err(|error| format!("invalid compiled protocol catalogue: {error}"))
        })
        .as_ref()
        .map_err(Clone::clone)
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProtocolConfig {
    #[serde(default)]
    settings: BTreeMap<String, String>,
    #[serde(default)]
    param_map: BTreeMap<String, String>,
}

pub(super) fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(v) => *v,
        Value::Number(v) => v.as_f64() != Some(0.0),
        Value::String(v) => !v.is_empty(),
        Value::Array(v) => !v.is_empty(),
        Value::Object(v) => !v.is_empty(),
    }
}

pub(super) fn object_or_empty(value: &Value) -> Result<Object, &'static str> {
    value
        .as_object()
        .cloned()
        .or_else(|| (!truthy(value)).then(Object::new))
        .ok_or("invalid Service connection schema")
}

fn whitespace(character: char) -> bool {
    character.is_whitespace() || matches!(character, '\u{1c}'..='\u{1f}')
}

fn integer(value: &str) -> bool {
    let value = value.trim();
    let value = value.strip_prefix(['+', '-']).unwrap_or(value);
    let mut previous_digit = false;
    for character in value.chars() {
        if character.general_category() == GeneralCategory::DecimalNumber {
            previous_digit = true;
        } else if character == '_' && previous_digit {
            previous_digit = false;
        } else {
            return false;
        }
    }
    previous_digit
}

fn retired_calendar_role(name: &str) -> bool {
    matches!(
        name,
        "access_mode"
            | "trigger_on_start"
            | "trigger_on_alarm"
            | "action_kind"
            | "process_workflow_id"
            | "action_instructions"
    )
}

pub(super) fn reconcile_protocol_params(
    source: &Catalogue,
    schema: &Value,
    mail: &Value,
    calendar: &Value,
    preserve: &BTreeSet<String>,
) -> Result<Object, &'static str> {
    let mut schema = object_or_empty(schema)?;
    let mut params = object_or_empty(schema.get("params").unwrap_or(&Value::Null))?;
    if params.values().any(|definition| !definition.is_object()) {
        return Err("invalid Service connection parameter definition");
    }
    let original = params.clone();
    for (name, protocol, input) in [
        ("mail", &source.mail, mail),
        ("calendar", &source.calendar, calendar),
    ] {
        let definitions: BTreeMap<_, _> = protocol
            .parameters
            .iter()
            .enumerate()
            .map(|(index, param)| (param.name.as_str(), (param, param.definition(name, index))))
            .collect();
        let owned: BTreeSet<_> = definitions
            .values()
            .filter_map(|(_, data)| data["description"].as_str())
            .collect();
        params.retain(|key, data| {
            !truthy(&data["builtin"])
                || preserve.contains(key)
                || !data["description"]
                    .as_str()
                    .is_some_and(|desc| owned.contains(desc))
        });
        if input.is_null() {
            for (key, (_, data)) in &definitions {
                if preserve.contains(*key) {
                    params
                        .entry((*key).to_owned())
                        .or_insert_with(|| data.clone());
                } else if params
                    .get(*key)
                    .is_some_and(|current| current["description"] == data["description"])
                {
                    params.remove(*key);
                }
            }
            continue;
        }
        let mut config: ProtocolConfig = serde_json::from_value(input.clone())
            .map_err(|_| "invalid Service protocol settings or connection roles")?;
        let bound: BTreeSet<_> = protocol
            .bindings
            .iter()
            .map(|binding| binding.legacy_parameter.as_str())
            .collect();
        if !config.settings.is_empty()
            && config
                .settings
                .keys()
                .any(|key| !definitions.contains_key(key.as_str()) || bound.contains(key.as_str()))
        {
            return Err("unknown Service protocol setting");
        }
        for (key, (param, data)) in &definitions {
            if bound.contains(key) {
                continue;
            }
            if !config.settings.is_empty() {
                let value = config.settings.get(*key).unwrap_or(&param.default);
                if (param.required && value.trim_matches(whitespace).is_empty())
                    || value.len() > 65536
                    || (!value.is_empty()
                        && ((matches!(param.kind.as_str(), "integer" | "agent" | "user")
                            && !integer(value))
                            || (param.kind == "boolean"
                                && !matches!(
                                    value.to_ascii_lowercase().as_str(),
                                    "true" | "false" | "0" | "1"
                                ))
                            || (!param.options.is_empty() && !param.options.contains(value))))
                {
                    return Err("invalid value for a Service protocol setting");
                }
            } else {
                let mut data = data.clone();
                if name == "mail"
                    && *key == "poll_interval_s"
                    && let Some(previous) = original.get(*key)
                    && truthy(&previous["builtin"])
                    && previous["description"] == data["description"]
                    && let Some(default) = previous.get("default")
                {
                    data["default"] = default.clone();
                }
                params.insert((*key).into(), data);
            }
        }
        let has_raw_mapping = !config.param_map.is_empty();
        if name == "calendar" {
            config
                .param_map
                .retain(|role, _| !retired_calendar_role(role));
        }
        if config.param_map.keys().any(|role| {
            !protocol
                .bindings
                .iter()
                .any(|binding| binding.role == *role)
        }) {
            return Err("unknown Service protocol connection role");
        }
        let mut used = BTreeMap::new();
        for binding in &protocol.bindings {
            if name == "calendar" && config.param_map.is_empty()
                || binding.role == "poll_interval_minutes"
                    && config
                        .param_map
                        .get(&binding.role)
                        .is_none_or(String::is_empty)
            {
                continue;
            }
            let target = config
                .param_map
                .get(&binding.role)
                .map(String::as_str)
                .unwrap_or(
                    if config.settings.is_empty() && config.param_map.is_empty() {
                        &binding.legacy_parameter
                    } else {
                        ""
                    },
                );
            let (param, data) = definitions
                .get(binding.legacy_parameter.as_str())
                .ok_or("unknown parameter in compiled Service protocol catalogue")?;
            if target.is_empty() && !param.required {
                continue;
            }
            if target.trim_matches(whitespace).is_empty() || target.chars().count() > 100 {
                return Err("invalid Service protocol connection parameter reference");
            }
            let signature = (param.kind.as_str(), param.widget.as_deref().unwrap_or(""));
            if used
                .insert(target, signature)
                .is_some_and(|previous| previous != signature)
            {
                return Err("incompatible Service protocol connection roles");
            }
            let current = params
                .get(target)
                .filter(|value| truthy(value))
                .or_else(|| original.get(target));
            if current.is_none() && (!config.settings.is_empty() || has_raw_mapping) {
                return Err("Service protocol refers to an unknown connection parameter");
            }
            if let Some(current) = current.filter(|value| truthy(value)) {
                if current.get("type").is_some_and(|kind| kind != signature.0) {
                    return Err("incompatible Service protocol connection parameter type");
                }
                if truthy(&current["widget"]) && current["widget"] != signature.1 {
                    return Err("incompatible Service protocol connection parameter widget");
                }
            }
            let saved = params.entry(target.to_owned()).or_insert_with(|| {
                let mut data = data.clone();
                if binding.login_label {
                    data["label"] = json!("services.connectionParamLabels.login");
                    data["description"] = json!("");
                }
                data
            });
            if let Some(widget) = &param.widget {
                saved["widget"] = json!(widget);
            }
        }
    }
    schema.insert("params".into(), Value::Object(params));
    Ok(schema)
}
