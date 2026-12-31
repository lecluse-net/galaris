//! Validate each schema node without expanding shared definitions. Only
//! references within this request can be resolved by the execution worker.
use super::{Check, INVALID};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

pub(super) fn local(schema: &Value) -> Check {
    let mut anchors = HashMap::new();
    let mut nodes = vec![schema];
    let mut index = 0;
    while let Some(node) = nodes.get(index).copied() {
        index += 1;
        if let Some(fields) = node.as_object() {
            for (name, value) in fields {
                match name.as_str() {
                    "$anchor" | "$dynamicAnchor" => {
                        if let Some(anchor) = value.as_str() {
                            anchors.insert(anchor, node);
                        }
                    }
                    "properties" | "patternProperties" | "definitions" | "$defs"
                    | "dependencies" | "dependentSchemas" => {
                        if let Some(map) = value.as_object() {
                            nodes.extend(map.values());
                        }
                    }
                    "allOf" | "anyOf" | "oneOf" | "prefixItems" | "items" if value.is_array() => {
                        nodes.extend(value.as_array().unwrap());
                    }
                    "not"
                    | "if"
                    | "then"
                    | "else"
                    | "items"
                    | "additionalItems"
                    | "additionalProperties"
                    | "contains"
                    | "unevaluatedItems"
                    | "unevaluatedProperties"
                    | "propertyNames"
                    | "contentSchema" => {
                        nodes.push(value);
                    }
                    _ => {}
                }
            }
        }
    }

    // Only edges evaluated on the *same* instance can form a non-progressing
    // cycle. A recursive property or array item consumes a child of finite JSON.
    let mut finished = HashSet::new();
    let mut active = HashSet::new();
    let mut stack = Vec::new();
    for start in nodes {
        stack.push((start, false));
        while let Some((node, exiting)) = stack.pop() {
            let id = std::ptr::from_ref(node);
            if exiting {
                active.remove(&id);
                finished.insert(id);
                continue;
            }
            if finished.contains(&id) {
                continue;
            }
            if !active.insert(id) {
                return Err(INVALID);
            }
            stack.push((node, true));
            let Some(object) = node.as_object() else {
                continue;
            };
            for (name, value) in object {
                match name.as_str() {
                    "$ref" | "$recursiveRef" | "$dynamicRef" => {
                        let reference = value
                            .as_str()
                            .and_then(|s| s.strip_prefix('#'))
                            .ok_or(INVALID)?;
                        let target = if reference.is_empty() || reference.starts_with('/') {
                            schema.pointer(reference)
                        } else {
                            anchors.get(reference).copied()
                        };
                        stack.push((target.ok_or(INVALID)?, false));
                    }
                    "not" | "if" | "then" | "else" => stack.push((value, false)),
                    "allOf" | "anyOf" | "oneOf" => {
                        if let Some(values) = value.as_array() {
                            stack.extend(values.iter().map(|value| (value, false)));
                        }
                    }
                    "dependencies" | "dependentSchemas" => {
                        if let Some(values) = value.as_object() {
                            stack.extend(values.values().map(|value| (value, false)));
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    jsonschema::validator_for(schema)
        .map(|_| ())
        .map_err(|_| INVALID)
}
