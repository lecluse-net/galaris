//! One occurrence per durable REST effect. Keep only the position, the
//! original collection and the requested aggregate while the loop is live.
use super::{Patch, Value, json, normalize};
use crate::app::process::simulation::expressions::Condition;

fn condition(text: &str, index: u64) -> Option<bool> {
    let compact: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    if compact == "true()" {
        return Some(true);
    }
    if compact == "false()" {
        return Some(false);
    }
    let mut expression = text.replace("$loopCounter", "index");
    if !["!=", "<=", ">="].iter().any(|op| expression.contains(op)) {
        expression = expression.replace('=', "==");
    }
    Condition::parse(&expression, &[], true)?.decide(&Value::Null, index)
}

fn due(task: &Value, frame: &Value) -> Option<bool> {
    let index = frame["index"].as_u64()?;
    let standard = &task["standard_loop"];
    if standard.is_object() {
        if standard["maximum"].as_u64().is_some_and(|max| index >= max) {
            return Some(false);
        }
        if index == 0 && standard["test_before"] != true {
            return Some(true);
        }
        return condition(standard["condition"].as_str()?, index);
    }
    let count = frame["count"].as_u64()?;
    let after = task["multi_instance"]["completion_after"].as_u64();
    Some(index < count && after.is_none_or(|threshold| index < threshold))
}

pub(super) fn begin(
    task: &Value,
    graph: &Value,
    data: &Value,
    native: &mut Value,
    context: &mut Value,
) -> Option<(bool, Option<Value>)> {
    let settings = &task["multi_instance"];
    if !settings.is_object() && !task["standard_loop"].is_object() {
        return Some((true, None));
    }
    if native["rest_loop"].is_null() {
        let mut frame = json!({"node":task["id"],"index":0,"collected":[]});
        if settings.is_object() {
            if let Some(name) = settings["array_variable"].as_str() {
                let items = data[name]["value"].as_array()?;
                frame["items"] = json!(items);
                frame["count"] = json!(items.len());
            } else if let Some(name) = settings["count_variable"].as_str() {
                frame["count"] = json!(data[name]["value"].as_u64()?);
            } else {
                frame["count"] = json!(settings["cardinality"].as_u64()?);
            }
        }
        native["rest_loop"] = frame;
    }
    let frame = &native["rest_loop"];
    if frame["node"] != task["id"] {
        return None;
    }
    context["loop_index"] = frame["index"].clone();
    if !due(task, frame)? {
        return Some((false, None));
    }
    let Some(name) = settings["item_variable"].as_str() else {
        return Some((true, None));
    };
    let position = usize::try_from(frame["index"].as_u64()?).ok()?;
    let item = frame["items"].as_array()?.get(position)?;
    let field = graph["variables"]
        .as_array()?
        .iter()
        .find(|f| f["name"] == name)?;
    let mut bound = data.clone();
    bound[name] = normalize(field, item, true)?;
    Some((true, Some(bound)))
}

pub(super) fn advance(
    task: &Value,
    native: &mut Value,
    patch: &mut Patch,
    executed: bool,
) -> Option<()> {
    let output = &task["multi_instance"]["output"];
    if !task["multi_instance"].is_object() && !task["standard_loop"].is_object() {
        return Some(());
    }
    let frame = &mut native["rest_loop"];
    if executed {
        if output.is_object() {
            let item = patch.remove(output["item_variable"].as_str()?)?;
            frame["collected"].as_array_mut()?.push(item);
        }
        frame["index"] = json!(frame["index"].as_u64()?.checked_add(1)?);
        if due(task, frame)? {
            return Some(());
        }
    }
    if output.is_object() {
        patch.insert(
            output["array_variable"].as_str()?.into(),
            json!({"type":"array","value":frame["collected"].take()}),
        );
    }
    native.as_object_mut()?.remove("rest_loop");
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn repeated_rest_freezes_input_and_uses_the_declared_stop() {
        let mut native = json!({});
        let graph = json!({"variables":[{"name":"amount","type":"int","nullable":false}]});
        let task = json!({"id":"batch","multi_instance":{"array_variable":"items","item_variable":"amount",
            "output":{"array_variable":"results","item_variable":"unit"}}});
        let mut data = json!({"items":{"type":"array","value":[{"type":"int","value":9},{"type":"int","value":21}]}});
        for (i, n) in [9, 21].into_iter().enumerate() {
            let (due, bound) = begin(&task, &graph, &data, &mut native, &mut json!({})).unwrap();
            assert!(due);
            data["items"]["value"] = json!([]);
            assert_eq!(bound.unwrap()["amount"]["value"], n);
            let mut patch = Patch::new();
            patch.insert("unit".to_string(), json!({"type":"int","value":n*2}));
            advance(&task, &mut native, &mut patch, true).unwrap();
            if i == 0 {
                assert!(patch.is_empty());
            } else {
                assert_eq!(patch["results"]["value"][1]["value"], 42);
                assert!(native["rest_loop"].is_null());
            }
        }
        let task = json!({"id":"repeat","standard_loop":{"condition":"($loopCounter + 1) * 2 <= 6","test_before":true}});
        for index in 0..3 {
            let mut context = json!({});
            assert!(
                begin(&task, &graph, &data, &mut native, &mut context)
                    .unwrap()
                    .0
            );
            assert_eq!(context["loop_index"], index);
            advance(&task, &mut native, &mut Patch::new(), true).unwrap();
        }
        assert!(native["rest_loop"].is_null());
    }
}
