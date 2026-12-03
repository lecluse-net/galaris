//! Responses wire for the scoped local read and Skills projection.

use std::collections::BTreeSet;

use serde_json::{Value, json};

use super::{openrouter, openrouter_documentation_read::TOOL as DOC};
use crate::{
    responses::{GatewayFunction, complete_serial_tool_sse},
    sse::Decoder,
};

const LOAD: &str = "load_capability";
const TASK_GET: &str = "task_get";
const TASK_LIST: &str = "task_list";
const ROOMS: &str = "messenger_list_rooms";
const HISTORY: &str = "messenger_room_history";
const USERS: &str = "messenger_search_users";
const MESSENGER: [&str; 3] = [ROOMS, HISTORY, USERS];
const DIRECTORY: [&str; 5] = [
    "agent_get",
    "agent_list",
    "agent_team_list",
    "team_list",
    "team_members",
];
const READERS: [&str; 4] = [
    "skill_galaris_read_file",
    "skill_galaris_knowledge_read_file",
    "skill_galaris_lab_read_file",
    "skill_galaris_plugin_development_read_file",
];
const MAX_PROJECTION: usize = 64 * 1024;
pub(crate) const MAX_RESULT_BYTES: usize = 2 * 1024 * 1024;

/// No declaration is silently dropped. This projection does not determine
/// whether a user can see a definition or which Skill owns a file.
pub(crate) fn definitions(projected: &[Value]) -> Option<Value> {
    if !(1..=4 + READERS.len() + DIRECTORY.len() + MESSENGER.len()).contains(&projected.len())
        || serde_json::to_vec(projected).ok()?.len() > MAX_PROJECTION
    {
        return None;
    }
    let mut names = BTreeSet::new();
    let mut wire = Vec::new();
    for definition in projected {
        let name = GatewayFunction::name(&definition["name"])?;
        let description = definition["description"]
            .as_str()
            .filter(|v| !v.trim().is_empty() && !v.contains('\0'))?;
        if !names.insert(name) {
            return None;
        }
        let schema = match name {
            DOC | TASK_GET | TASK_LIST if definition.get("parameters").is_none() => {
                &definition["inputSchema"]
            }
            ROOMS | HISTORY | USERS if definition.get("parameters").is_none() => {
                &definition["inputSchema"]
            }
            name if DIRECTORY.contains(&name) && definition.get("parameters").is_none() => {
                &definition["inputSchema"]
            }
            name if (name == LOAD || READERS.contains(&name))
                && definition.get("inputSchema").is_none()
                && definition["type"] == "function" =>
            {
                &definition["parameters"]
            }
            _ => return None,
        };
        let properties = schema["properties"].as_object()?;
        if schema["type"] != "object"
            || schema
                .get("additionalProperties")
                .is_some_and(|v| v != false)
        {
            return None;
        }
        let no_required = schema["required"].is_null() || schema["required"] == json!([]);
        match name {
            DOC if properties.is_empty() && no_required => {}
            ROOMS if properties.is_empty() && no_required => {}
            USERS
                if no_required
                    && properties.len() == 1
                    && properties.get("query") == Some(&json!({"type":"string","default":""})) => {}
            HISTORY
                if properties.len() == 3
                    && schema["required"] == json!(["room_id"])
                    && properties.get("room_id") == Some(&json!({"type":"string"}))
                    && properties.get("limit") == Some(&json!({"type":"integer","default":20}))
                    && properties.get("cursor")
                        == Some(
                            &json!({"anyOf":[{"type":"string"},{"type":"null"}],"default":null}),
                        ) => {}
            TASK_GET
                if schema["required"] == json!(["task_id"])
                    && properties.len() == 1
                    && properties
                        .get("task_id")
                        .is_some_and(|id| id["type"] == "string") => {}
            TASK_LIST
                if no_required
                    && properties.len() == 2
                    && properties
                        .get("active_only")
                        .is_some_and(|active| active["type"] == "boolean")
                    && properties
                        .get("limit")
                        .is_some_and(|limit| limit["type"] == "integer") => {}
            name if DIRECTORY.contains(&name)
                && !properties.is_empty()
                && properties.len() <= 5
                && (no_required
                    || schema["required"].as_array().is_some_and(|fields| {
                        fields.iter().all(|field| {
                            field
                                .as_str()
                                .is_some_and(|field| properties.contains_key(field))
                        })
                    })) => {}
            LOAD if schema["required"] == json!(["id"])
                && properties.len() == 1
                && properties
                    .get("id")
                    .is_some_and(|id| id["type"] == "string" && id.get("enum").is_none()) => {}
            name if READERS.contains(&name)
                && no_required
                && properties.len() == 2
                && ["path", "section"].iter().all(|key| {
                    properties
                        .get(*key)
                        .is_some_and(|value| value["type"] == "string")
                }) => {}
            _ => return None,
        }
        let strict = match definition.get("strict") {
            Some(value) => value.as_bool()?,
            None => false,
        };
        wire.push(json!({"type":"function","name":name,"description":description,"parameters":schema,"strict":strict}));
    }
    (names.contains(LOAD) || READERS.iter().any(|reader| names.contains(reader)))
        .then_some(Value::Array(wire))
}

pub(super) fn offered<'a>(tools: &'a Value, name: &str) -> Option<&'a Value> {
    tools.as_array()?.iter().find(|tool| tool["name"] == name)
}

fn directory_argument(value: &Value, schema: &Value) -> bool {
    let scalar = |schema: &Value| {
        schema["enum"]
            .as_array()
            .is_none_or(|items| items.contains(value))
            && match schema["type"].as_str() {
                Some("integer") => value.as_i64().is_some(),
                Some("string") => value.as_str().is_some_and(|text| !text.contains('\0')),
                Some("null") => value.is_null(),
                _ => false,
            }
    };
    if let Some(alternatives) = schema["anyOf"].as_array() {
        alternatives.iter().any(scalar)
    } else {
        scalar(schema)
    }
}

/// Validate the closed wire shape against the *actual* declaration for this
/// slot. File existence, section semantics and authorization stay with Skills.
pub(crate) fn accepts(tools: &Value, name: &str, arguments: &Value) -> bool {
    let Some(declaration) = offered(tools, name) else {
        return false;
    };
    let Some(arguments) = arguments.as_object() else {
        return false;
    };
    if name == DOC || name == ROOMS {
        return arguments.is_empty();
    }
    if name == TASK_GET {
        return arguments.len() == 1
            && arguments
                .get("task_id")
                .and_then(Value::as_str)
                .is_some_and(|id| !id.contains('\0'));
    }
    if name == TASK_LIST {
        return arguments.iter().all(|(key, value)| match key.as_str() {
            "active_only" => value.is_boolean(),
            "limit" => value.as_i64().is_some(),
            _ => false,
        });
    }
    let properties = &declaration["parameters"]["properties"];
    if DIRECTORY.contains(&name) || MESSENGER.contains(&name) {
        return declaration["parameters"]["required"]
            .as_array()
            .is_none_or(|fields| {
                fields.iter().all(|field| {
                    field
                        .as_str()
                        .is_some_and(|field| arguments.contains_key(field))
                })
            })
            && arguments.iter().all(|(key, value)| {
                properties
                    .get(key)
                    .is_some_and(|schema| directory_argument(value, schema))
            });
    }
    // Keep unavailable IDs and missing Skill sections with the owner. Its
    // journal returns the historical error, not authorization inferred from
    // a name or from a schema-only provider call.
    (name != LOAD || arguments.contains_key("id"))
        && arguments.iter().all(|(key, value)| {
            properties.get(key).is_some() && value.as_str().is_some_and(|text| !text.contains('\0'))
        })
}

pub(super) fn receipt(stream: &[u8], tools: &Value) -> Result<(String, Value), &'static str> {
    let invalid = "OpenRouter did not complete the exact local tool slot";
    // Both decoders are pure and consume the same bounded stream. This never
    // retries the submission or falls back to another provider.
    if let Ok((text, receipt)) = openrouter::receipt(stream) {
        return known_usage(receipt).map(|receipt| (text, receipt));
    }
    if !tools.is_array() {
        return Err(invalid);
    }
    // Select the supplied name only from a completed single item and only if
    // it was offered. The shared decoder checks every fragment against it.
    let mut selected = None;
    let mut decoder = Decoder::default();
    decoder.push(stream, |data, _| {
        if data == b"[DONE]" {
            return Ok(());
        }
        let event: Value = serde_json::from_slice(data).map_err(|_| invalid)?;
        if event["type"] == "response.completed" {
            let Some([item]) = event["response"]["output"].as_array().map(Vec::as_slice) else {
                return Err(invalid);
            };
            let name = item["name"]
                .as_str()
                .filter(|name| offered(tools, name).is_some())
                .ok_or(invalid)?;
            if selected.replace(name.to_owned()).is_some() {
                return Err(invalid);
            }
        }
        Ok(())
    })?;
    decoder.finish()?;
    let name = selected.ok_or(invalid)?;
    let (text, terminal) = complete_serial_tool_sse(stream, &name)?;
    let Some([item]) = terminal["output"].as_array().map(Vec::as_slice) else {
        return Err(invalid);
    };
    let call = GatewayFunction::completed(item, &name).ok_or(invalid)?;
    if !accepts(tools, call.name, &call.arguments) {
        return Err(invalid);
    }
    let mut receipt = known_usage(openrouter::accounting_receipt(&terminal)?)?;
    receipt["output"] = terminal["output"].clone();
    Ok((text, receipt))
}

fn known_usage(receipt: Value) -> Result<Value, &'static str> {
    if GatewayFunction::identifier(&receipt["id"]).is_some()
        && receipt["usage"]["input_tokens"].is_i64()
        && receipt["usage"]["output_tokens"].is_i64()
    {
        Ok(receipt)
    } else {
        Err("OpenRouter local tool slot omitted token accounting")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn skill() -> Value {
        json!({"type":"function","name":LOAD,"description":"Load a deferred skill.","parameters":{
            "type":"object","properties":{"id":{"type":"string"}},"required":["id"]
        }})
    }

    fn reader(name: &str) -> Value {
        json!({"type":"function","name":name,"description":"Read a loaded package resource.","parameters":{
            "type":"object","properties":{"path":{"type":"string","default":""},
                "section":{"type":"string","default":"","enum":["","Test heading"]}},"additionalProperties":false
        }})
    }

    fn doc() -> Value {
        json!({"name":DOC,"description":"List the installed documentation.",
            "inputSchema":{"type":"object","properties":{},"additionalProperties":false}})
    }

    fn encode(name: &str, arguments: Value, model: &str, completed: bool) -> Vec<u8> {
        let arguments = arguments.to_string();
        let item = json!({"type":"function_call","id":"item_fixture","call_id":"call_fixture",
            "name":name,"arguments":arguments,"status":"completed"});
        let mut initial = item.clone();
        initial["arguments"] = json!("");
        initial["status"] = json!("in_progress");
        let mut events = vec![
            json!({"type":"response.created","response":{"id":"gen-fixture","status":"in_progress","output":[]}}),
            json!({"type":"response.output_item.added","output_index":0,"item":initial}),
            json!({"type":"response.function_call_arguments.delta","output_index":0,"item_id":"item_fixture","delta":arguments}),
            json!({"type":"response.function_call_arguments.done","output_index":0,"item_id":"item_fixture","arguments":arguments}),
            json!({"type":"response.output_item.done","output_index":0,"item":item}),
        ];
        if completed {
            events.push(json!({"type":"response.completed","response":{"id":"gen-fixture","model":model,
                "status":"completed","output":[item],"usage":{"prompt_tokens":"22","completion_tokens":3,"cost":"0.012"}}}));
        }
        events
            .into_iter()
            .enumerate()
            .map(|(index, mut event)| {
                event["sequence_number"] = json!(index);
                format!("data: {event}\n\n")
            })
            .collect::<String>()
            .into_bytes()
    }

    #[test]
    fn only_a_fully_received_offered_call_has_a_read_receipt() {
        let both = definitions(&[doc(), skill()]).unwrap();
        assert_eq!(both[0]["name"], DOC);
        assert_eq!(both[1]["name"], LOAD);
        let completed = encode(LOAD, json!({"id":"test-guide"}), openrouter::MODEL, true);
        let (text, receipt) = super::receipt(&completed, &both).unwrap();
        assert!(text.is_empty());
        assert_eq!(receipt["output"][0]["call_id"], "call_fixture");
        assert_eq!(
            receipt["usage"],
            json!({"input_tokens":22,"output_tokens":3,"cost":0.012})
        );
        assert!(super::receipt(&completed, &Value::Null).is_err()); // Final slot.
        for (name, args, model, done) in [
            ("task_run", json!({}), openrouter::MODEL, true),
            (LOAD, json!({"id":9}), openrouter::MODEL, true),
            (LOAD, json!({}), openrouter::MODEL, true),
            (
                LOAD,
                json!({"id":"test-guide","section":"extra"}),
                openrouter::MODEL,
                true,
            ),
            (LOAD, json!({"id":"test-guide"}), "model-other", true),
            (LOAD, json!({"id":"test-guide"}), openrouter::MODEL, false),
            (DOC, json!({"extra":true}), openrouter::MODEL, true),
        ] {
            assert!(super::receipt(&encode(name, args, model, done), &both).is_err());
        }
        // The Skill owner decides whether this valid string names a deferred
        // capability and determines its historical output.
        let unavailable = encode(LOAD, json!({"id":"other-guide"}), openrouter::MODEL, true);
        assert!(super::receipt(&unavailable, &both).is_ok());
    }

    #[test]
    fn never_drop_an_unsupported_or_conflicting_definition() {
        let mut unknown = skill();
        unknown["name"] = json!("task_run");
        assert!(definitions(&[doc(), skill(), unknown]).is_none());
        assert!(definitions(&[doc(), doc(), skill()]).is_none());
        assert!(definitions(&[doc()]).is_none());
        let mut altered = skill();
        altered["parameters"]["properties"]["id"]["enum"] = json!(["test-guide"]);
        assert!(definitions(&[doc(), altered]).is_none());
        assert!(definitions(&[doc(), reader("read_skill_file")]).is_none());
        assert!(definitions(&[doc(), reader("skill_other_read_file")]).is_none());
    }

    #[test]
    fn legacy_reader_names_are_exact_and_only_mounted_readers_are_accepted() {
        for (index, name) in READERS.iter().enumerate() {
            let declared = reader(name);
            let tools = definitions(&[doc(), skill(), declared.clone()]).unwrap();
            assert_eq!(tools[2]["parameters"], declared["parameters"]);
            let read = encode(
                name,
                json!({"path":"SKILL.md","section":"Test heading"}),
                openrouter::MODEL,
                true,
            );
            assert!(super::receipt(&read, &tools).is_ok());
            let hidden = encode(
                READERS[(index + 1) % READERS.len()],
                json!({}),
                openrouter::MODEL,
                true,
            );
            assert!(super::receipt(&hidden, &tools).is_err());
            let foreign_id = encode(name, json!({"id":"test-guide"}), openrouter::MODEL, true);
            assert!(super::receipt(&foreign_id, &tools).is_err());
        }
    }
}
