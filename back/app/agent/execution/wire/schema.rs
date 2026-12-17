//! Validate caller-supplied schemas before admission. Only JSON Pointer
//! references within this schema are supported. Bound the expanded tree as
//! well as the original input so a reference chain cannot amplify the work.

use super::{Check, INVALID};
use serde_json::Value;

const MAX_DEPTH: usize = 32;
const MAX_EXPANDED_NODES: usize = 4096;

pub(super) fn local(schema: &Value) -> Check {
    let mut budget = MAX_EXPANDED_NODES;
    visit(schema, schema, MAX_DEPTH, &mut budget, &mut vec![], 0)?;
    jsonschema::validator_for(schema)
        .map(|_| ())
        .map_err(|_| INVALID)
}

fn visit<'a>(
    root: &'a Value,
    node: &'a Value,
    depth: usize,
    budget: &mut usize,
    active: &mut Vec<(&'a str, usize)>,
    descent: usize,
) -> Check {
    if depth == 0 || *budget == 0 {
        return Err("unsupported");
    }
    *budget -= 1;
    match node {
        Value::Array(values) => {
            for value in values {
                visit(root, value, depth - 1, budget, active, descent)?;
            }
        }
        Value::Object(object) => {
            for (key, value) in object {
                match key.as_str() {
                    "$recursiveRef" | "$dynamicRef" => return Err("unsupported"),
                    "$ref" => {
                        let pointer = value
                            .as_str()
                            .and_then(|s| s.strip_prefix('#'))
                            .filter(|s| s.starts_with('/'))
                            .ok_or(INVALID)?;
                        // Work's PlanStep has nested steps. Recursion through
                        // an array item consumes a child of the finite JSON
                        // instance. A cycle at the same instance is invalid.
                        if let Some((_, previous)) =
                            active.iter().find(|(path, _)| *path == pointer)
                        {
                            if descent == *previous {
                                return Err(INVALID);
                            }
                            continue;
                        }
                        active.push((pointer, descent));
                        visit(
                            root,
                            root.pointer(pointer).ok_or(INVALID)?,
                            depth - 1,
                            budget,
                            active,
                            descent,
                        )?;
                        active.pop();
                    }
                    _ => {
                        let child = key == "items" && node["type"] == "array";
                        visit(
                            root,
                            value,
                            depth - 1,
                            budget,
                            active,
                            descent + usize::from(child),
                        )?;
                    }
                }
            }
        }
        _ => {}
    }
    Ok(())
}
