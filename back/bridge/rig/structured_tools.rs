use serde_json::{Value, json};

use crate::app::inference::contracts::Output;

/// OpenAI strict mode forces every property to be required and closes all
/// objects. Keep stable output contracts with optional fields or open maps
/// intact. Their arguments are still validated locally by the agent facade.
pub(super) fn needs_relaxed_tool(output: &Output) -> bool {
    let Output::ToolJson { schema, .. } = output else {
        return false;
    };
    !strict_compatible(schema)
}

pub(super) fn strict_compatible(schema: &Value) -> bool {
    if schema.get("default").is_some()
        || schema.get("maxItems").is_some()
        || schema.get("minItems").is_some()
        || schema.get("oneOf").is_some()
    {
        return false;
    }
    if schema["type"] == "object" {
        let Some(properties) = schema["properties"].as_object() else {
            return false;
        };
        let Some(required) = schema["required"].as_array() else {
            return false;
        };
        if schema
            .get("additionalProperties")
            .is_some_and(|additional| additional != &Value::Bool(false))
            || properties.keys().any(|name| {
                !required
                    .iter()
                    .any(|field| field.as_str() == Some(name.as_str()))
            })
            || properties
                .values()
                .any(|property| !strict_compatible(property))
        {
            return false;
        }
    }
    for key in ["$defs", "definitions"] {
        if schema[key]
            .as_object()
            .is_some_and(|definitions| definitions.values().any(|value| !strict_compatible(value)))
        {
            return false;
        }
    }
    if schema["type"] == "array"
        && schema
            .get("items")
            .is_none_or(|items| !items.is_object() || !strict_compatible(items))
    {
        return false;
    }
    schema["anyOf"]
        .as_array()
        .is_none_or(|options| options.iter().all(strict_compatible))
}

/// OpenAI expects an explicit property table even for a JSON dictionary. Keep
/// its additional-value schema intact, including when it refers to a JSON value.
pub(super) fn project_openai_schema(schema: &mut Value) {
    let Some(schema) = schema.as_object_mut() else {
        return;
    };
    if schema.get("type").and_then(Value::as_str) == Some("object") {
        schema.entry("properties").or_insert_with(|| json!({}));
        schema
            .entry("additionalProperties")
            .or_insert(Value::Bool(false));
    }
    for key in ["properties", "$defs", "definitions"] {
        if let Some(children) = schema.get_mut(key).and_then(Value::as_object_mut) {
            children.values_mut().for_each(project_openai_schema);
        }
    }
    for key in ["additionalProperties", "items"] {
        if let Some(child) = schema.get_mut(key) {
            project_openai_schema(child);
        }
    }
    if let Some(options) = schema.get_mut("anyOf").and_then(Value::as_array_mut) {
        options.iter_mut().for_each(project_openai_schema);
    }
}
