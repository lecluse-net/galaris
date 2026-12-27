//! An OpenAI output schema is data. It cannot name a registered application
//! contract, choose a native tool or load a remote schema.
use super::*;

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum ResponseFormat {
    Text,
    JsonObject,
    JsonSchema { json_schema: Schema },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Schema {
    name: String,
    schema: Value,
    description: Option<String>,
    strict: Option<bool>,
}

pub(super) fn output(
    format: Option<ResponseFormat>,
    additional: &mut Map<String, Value>,
) -> Result<Output, ApiError> {
    match format {
        None | Some(ResponseFormat::Text) => Ok(Output::Text),
        Some(ResponseFormat::JsonObject) => {
            additional.insert("response_format".into(), json!({"type":"json_object"}));
            Ok(Output::Json {
                name: "json_object".to_owned(),
                schema: json!({"type":"object"}),
            })
        }
        Some(ResponseFormat::JsonSchema {
            json_schema:
                Schema {
                    name,
                    mut schema,
                    description,
                    strict,
                },
        }) => {
            if !schema.is_object() || !local(&schema) {
                return Err(invalid("Expected a self-contained JSON schema"));
            }
            if let Some(description) = description {
                schema["description"] = Value::String(description);
            }
            if strict == Some(false) {
                // A preference is not an output contract. Preserve it on the wire
                // without rejecting usable provider output against that schema.
                additional.insert("response_format".into(), json!({
                    "type":"json_schema","json_schema":{"name":name,"schema":schema,"strict":false}
                }));
                Ok(Output::Text)
            } else {
                Ok(Output::Json { name, schema })
            }
        }
    }
}

pub(in crate::app::llm) fn local(value: &Value) -> bool {
    match value {
        Value::Object(object) => object.iter().all(|(key, value)| match key.as_str() {
            "$ref" | "$recursiveRef" | "$dynamicRef" => {
                value.as_str().is_some_and(|s| s.starts_with('#'))
            }
            _ => local(value),
        }),
        Value::Array(values) => values.iter().all(local),
        _ => true,
    }
}

/// A provider's native Responses envelope must expose the object which
/// passed validation, even if its decoder reconstructed partial fragments.
pub(in crate::app::llm) fn verified_output(document: &Value, expected: Option<&Value>) -> bool {
    let Some(expected) = expected else {
        return true;
    };
    let Some(items) = document["output"].as_array() else {
        return false;
    };
    let mut output = String::new();
    for item in items {
        if item["type"] == "reasoning" {
            continue;
        }
        if item["type"] != "message" || item["role"] != "assistant" {
            return false;
        }
        let Some(parts) = item["content"].as_array() else {
            return false;
        };
        for part in parts {
            let Some(text) = part["text"]
                .as_str()
                .filter(|_| part["type"] == "output_text")
            else {
                return false;
            };
            output.push_str(text);
        }
    }
    serde_json::from_str::<Value>(&output)
        .as_ref()
        .is_ok_and(|value| value == expected)
}
